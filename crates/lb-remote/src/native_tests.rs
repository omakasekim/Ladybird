//! Loopback tests of the native SSH client against the in-process russh server
//! ([`crate::testing`]). No external hosts, no real ssh, keys generated per test.

use super::*;
use crate::testing::{ServerConfig, TestServer, random_key, write_key};
use std::sync::atomic::AtomicUsize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Env {
    dir: tempfile::TempDir,
    key_path: PathBuf,
    known_hosts: PathBuf,
    key: russh::keys::PrivateKey,
}

impl Env {
    fn new() -> Env {
        let dir = tempfile::Builder::new()
            .prefix("lbn")
            .tempdir_in(lb_common::testdir::short_root())
            .unwrap();
        let key = random_key();
        let key_path = dir.path().join("id_test");
        write_key(&key, &key_path).unwrap();
        let known_hosts = dir.path().join("known_hosts");
        Env {
            known_hosts,
            key_path,
            key,
            dir,
        }
    }

    fn remote_home(&self) -> PathBuf {
        let h = self.dir.path().join("rh");
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    fn server_cfg(&self) -> ServerConfig {
        ServerConfig {
            user: "tester".into(),
            authorized: vec![self.key.public_key().clone()],
            home: self.remote_home(),
        }
    }

    fn endpoint(&self, port: u16) -> Endpoint {
        Endpoint {
            alias: "loop".into(),
            host: "127.0.0.1".into(),
            port,
            user: "tester".into(),
            identity_files: vec![self.key_path.clone()],
            identities_only: false,
            known_hosts: vec![self.known_hosts.clone()],
            ..Default::default()
        }
    }

    fn route(&self, port: u16) -> Route {
        Route::direct(self.endpoint(port))
    }

    fn trust(&self, srv: &TestServer) {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.known_hosts)
            .unwrap();
        f.write_all(srv.known_hosts_line("127.0.0.1").as_bytes())
            .unwrap();
    }
}

fn opts() -> ConnectOptions {
    ConnectOptions {
        agent: Agent::Off,
        connect_timeout: Duration::from_secs(10),
        backoff_initial: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        ..Default::default()
    }
}

fn ssh_err(e: &anyhow::Error) -> &SshError {
    e.downcast_ref::<SshError>()
        .unwrap_or_else(|| panic!("not an SshError: {e:#}"))
}

#[tokio::test]
async fn identity_file_auth_and_exec() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let s = Session::connect(&env.route(srv.port()), &opts())
        .await
        .unwrap();
    let out = s.exec("echo hi; echo err >&2; exit 7", None).await.unwrap();
    assert_eq!(out.stdout, b"hi\n");
    assert_eq!(out.stderr, b"err\n");
    assert_eq!(out.status, Some(7));
    assert_eq!(srv.logins.load(Ordering::Relaxed), 1);
    // The server may not open channels towards us.
    assert_eq!(srv.open_hostile_channels().await, 0);
    let (os, _arch) = s.uname().await.unwrap();
    assert!(!os.is_empty());
}

#[tokio::test]
async fn agent_auth() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    // An in-process ssh-agent holding the key (russh's agent server).
    let sock = env.dir.path().join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let incoming = Box::pin(futures_util::stream::unfold(listener, |l| async move {
        let r = l.accept().await.map(|(s, _)| s);
        Some((r, l))
    }));
    let agent_task = tokio::spawn(russh::keys::agent::server::serve(incoming, ()));
    let mut add = AgentClient::connect_uds(&sock).await.unwrap();
    add.add_identity(&env.key, &[]).await.unwrap();
    let mut ep = env.endpoint(srv.port());
    ep.identity_files = vec![env.dir.path().join("no-such-key")];
    let route = Route::direct(ep);
    let mut o = opts();
    o.agent = Agent::Path(sock.clone());
    let s = Session::connect(&route, &o).await.unwrap();
    assert_eq!(s.exec("echo agent", None).await.unwrap().stdout, b"agent\n");
    agent_task.abort();
}

#[tokio::test]
async fn wrong_key_is_auth_failure() {
    let env = Env::new();
    let mut cfg = env.server_cfg();
    cfg.authorized = vec![random_key().public_key().clone()];
    let srv = TestServer::start(cfg).await;
    env.trust(&srv);
    let e = Session::connect(&env.route(srv.port()), &opts())
        .await
        .err()
        .unwrap();
    match ssh_err(&e) {
        SshError::AuthFailed { user, tried, .. } => {
            assert_eq!(user, "tester");
            assert!(tried.iter().any(|t| t.contains("id_test")), "{tried:?}");
        }
        other => panic!("{other:?}"),
    }
    // Messages name files, never key material.
    let text = format!("{e:#}");
    assert!(!text.contains("PRIVATE KEY"), "{text}");
}

#[tokio::test]
async fn host_key_mismatch_is_refused_without_asking() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    // known_hosts holds a *different* ed25519 key for this host:port.
    let impostor = TestServer::start_with_key(env.server_cfg(), random_key()).await;
    std::fs::write(
        &env.known_hosts,
        impostor
            .known_hosts_line("127.0.0.1")
            .replace(&impostor.port().to_string(), &srv.port().to_string()),
    )
    .unwrap();
    let asked = Arc::new(AtomicUsize::new(0));
    let a = asked.clone();
    let mut o = opts();
    o.prompt = Some(Arc::new(move |_q| {
        a.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { true })
    }));
    let e = Session::connect(&env.route(srv.port()), &o)
        .await
        .err()
        .unwrap();
    match ssh_err(&e) {
        SshError::HostKeyChanged { line, path, .. } => {
            assert_eq!(*line, 1);
            assert_eq!(path, &env.known_hosts);
        }
        other => panic!("{other:?}"),
    }
    assert!(format!("{e}").contains("REMOTE HOST KEY CHANGED"));
    assert_eq!(asked.load(Ordering::Relaxed), 0, "a mismatch never prompts");
    assert_eq!(
        srv.logins.load(Ordering::Relaxed),
        0,
        "no auth was attempted"
    );
    // A Domain does not retry it either.
    let d = Domain::new(env.route(srv.port()), opts());
    let t = std::time::Instant::now();
    let e2 = d.session().await.err().unwrap();
    assert!(t.elapsed() < Duration::from_millis(1500));
    assert_eq!(srv.accepted.load(Ordering::Relaxed), 2);
    // Only an explicit replace (the GUI's typed confirmation) gets past it: the old line goes
    // (kept in known_hosts.old), the new key is recorded, and the next connect works.
    let SshError::HostKeyChanged { question, .. } = ssh_err(&e2) else {
        panic!("{e2:#}")
    };
    assert_eq!(question.entry(), format!("[127.0.0.1]:{}", srv.port()));
    assert_eq!(question.replace().unwrap(), 1);
    let mut old = env.known_hosts.clone().into_os_string();
    old.push(".old");
    assert!(PathBuf::from(old).exists());
    Session::connect(&env.route(srv.port()), &opts())
        .await
        .unwrap();
}

#[tokio::test]
async fn unknown_host_key_needs_a_yes() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    let route = env.route(srv.port());
    // No prompt: refused with the fingerprint for the caller to show.
    let e = Session::connect(&route, &opts()).await.err().unwrap();
    let q = match ssh_err(&e) {
        SshError::UnknownHostKey { question, declined } => {
            assert!(!declined);
            question.clone()
        }
        other => panic!("{other:?}"),
    };
    let blob = crate::testing::blob(srv.host_key.public_key());
    assert_eq!(q.fingerprint, known_hosts::fingerprint(&blob));
    assert_eq!(q.algorithm, "ssh-ed25519");
    assert_eq!(q.learn_to, env.known_hosts);
    assert!(q.text().contains(&q.fingerprint));
    assert!(!env.known_hosts.exists(), "nothing written without a yes");
    // Prompt says no.
    let mut o = opts();
    o.prompt = Some(Arc::new(|_q| Box::pin(async { false })));
    let e = Session::connect(&route, &o).await.err().unwrap();
    assert!(matches!(
        ssh_err(&e),
        SshError::UnknownHostKey { declined: true, .. }
    ));
    assert!(!env.known_hosts.exists());
    // Prompt says yes: connects and records the key; the next connect needs no prompt.
    let seen = Arc::new(Mutex::new(None));
    let s2 = seen.clone();
    o.prompt = Some(Arc::new(move |q| {
        *s2.lock().unwrap() = Some(q.fingerprint.clone());
        Box::pin(async { true })
    }));
    Session::connect(&route, &o).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some(q.fingerprint.as_str())
    );
    assert_eq!(
        known_hosts::check(
            std::slice::from_ref(&env.known_hosts),
            "127.0.0.1",
            srv.port(),
            &blob
        ),
        HostKeyStatus::Known
    );
    Session::connect(&route, &opts()).await.unwrap();
    // The caller-side path (GUI): accept() from the error, then connect.
    let env2 = Env::new();
    let srv2 = TestServer::start(env2.server_cfg()).await;
    let e = Session::connect(&env2.route(srv2.port()), &opts())
        .await
        .err()
        .unwrap();
    let SshError::UnknownHostKey { question, .. } = ssh_err(&e) else {
        panic!()
    };
    question.accept().unwrap();
    Session::connect(&env2.route(srv2.port()), &opts())
        .await
        .unwrap();
}

async fn read_until(ch: &mut Channel<Msg>, needle: &str) -> String {
    let mut got = String::new();
    let fut = async {
        while let Some(m) = ch.wait().await {
            if let ChannelMsg::Data { data } = m {
                got.push_str(&String::from_utf8_lossy(&data));
                if got.contains(needle) {
                    return;
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}; got {got:?}"));
    got
}

#[tokio::test]
async fn plain_pty_channel() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let s = Session::connect(&env.route(srv.port()), &opts())
        .await
        .unwrap();
    let mut ch = s.open_pty("xterm-256color", 100, 30).await.unwrap();
    read_until(&mut ch, "fake-shell term=xterm-256color size=100x30").await;
    ch.window_change(120, 40, 0, 0).await.unwrap();
    read_until(&mut ch, "resize 120x40").await;
    ch.data(&b"ls\r"[..]).await.unwrap();
    read_until(&mut ch, "echo:ls").await;
    ch.data(&b"exit\r"[..]).await.unwrap();
    let mut status = None;
    while let Some(m) = ch.wait().await {
        if let ChannelMsg::ExitStatus { exit_status } = m {
            status = Some(exit_status);
        }
    }
    assert_eq!(status, Some(0));
    assert_eq!(
        srv.ptys.lock().unwrap().as_slice(),
        &[("xterm-256color".to_string(), 100, 30)]
    );
}

/// A stand-in `ladybirdd` in the "remote" home: `server.json` with a live pid (ours) and a
/// socket that answers `pong:<what it got>`.
fn fake_ladybirdd(home: &Path) -> tokio::task::JoinHandle<()> {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("server.json"),
        format!("{{\n  \"pid\": {}\n}}\n", std::process::id()),
    )
    .unwrap();
    let listener = tokio::net::UnixListener::bind(home.join("ladybird.sock")).unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut out = b"pong:".to_vec();
                    out.extend_from_slice(&buf[..n]);
                    if s.write_all(&out).await.is_err() {
                        break;
                    }
                }
            });
        }
    })
}

async fn roundtrip(s: &mut tokio::net::UnixStream, msg: &[u8]) -> Vec<u8> {
    s.write_all(msg).await.unwrap();
    let mut buf = vec![0u8; 5 + msg.len()];
    tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut buf))
        .await
        .unwrap()
        .unwrap();
    buf
}

#[tokio::test]
async fn streamlocal_to_remote_ladybirdd() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let rhome = env.dir.path().join("lbh");
    let _fake = fake_ladybirdd(&rhome);
    let mut d = Domain::new(env.route(srv.port()), opts());
    d.remote_home = Some(rhome.to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    let b = d.bootstrap().await.unwrap();
    assert!(!b.started, "the running server is found, not started");
    assert_eq!(b.socket, rhome.join("ladybird.sock").to_string_lossy());
    let mut a = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut a, b"hello").await, b"pong:hello");
    // A second stream reuses the session and the socket path (no new bootstrap).
    let execs = srv.execs.lock().unwrap().len();
    let mut b2 = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut b2, b"again").await, b"pong:again");
    assert_eq!(srv.execs.lock().unwrap().len(), execs);
    assert_eq!(d.connects(), 1);
}

#[tokio::test]
async fn missing_server_is_reported() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let mut d = Domain::new(env.route(srv.port()), opts());
    d.remote_home = Some(env.dir.path().join("empty").to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    let e = d.bootstrap().await.unwrap_err();
    match ssh_err(&e) {
        SshError::ServerMissing { os, arch } => {
            assert!(!os.is_empty() && !arch.is_empty(), "{os:?} {arch:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// Upload a tarball whose `bin/ladybirdd` is a python3 stand-in, then bootstrap starts it
/// from `~/.local/bin` and the socket answers through the tunnel.
#[tokio::test]
async fn install_then_bootstrap() {
    if std::process::Command::new("python3")
        .arg("-c")
        .arg("1")
        .output()
        .is_err()
    {
        eprintln!("python3 missing; skipping");
        return;
    }
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let stem = "ladybird-0.0.0-test-linux";
    let bin = env.dir.path().join("pkg").join(stem).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = r#"#!/bin/sh
H="$2"
printf '{\n  "pid": %s\n}\n' $$ > "$H/server.json"
exec python3 -c '
import socket, sys
s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(4)
while True:
    c, _ = s.accept()
    d = c.recv(256)
    c.sendall(b"pong:" + d); c.close()
' "$H/ladybird.sock"
"#;
    std::fs::write(bin.join("ladybirdd"), fake).unwrap();
    std::fs::write(bin.join("lb"), "#!/bin/sh\n").unwrap();
    let dist = env.dir.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    let tb = dist.join(format!("{stem}.tar.gz"));
    assert!(
        std::process::Command::new("tar")
            .arg("-czf")
            .arg(&tb)
            .arg("-C")
            .arg(env.dir.path().join("pkg"))
            .arg(stem)
            .status()
            .unwrap()
            .success()
    );
    let sum = crate::release::sha256_file(&tb).unwrap();
    std::fs::write(
        dist.join(format!("{stem}.tar.gz.sha256")),
        format!("{sum}  {stem}.tar.gz\n"),
    )
    .unwrap();
    let rel = crate::release::find(&[dist], "0.0.0", "test")
        .unwrap()
        .unwrap();

    let rhome = env.dir.path().join("lbh");
    let mut d = Domain::new(env.route(srv.port()), opts());
    d.remote_home = Some(rhome.to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    assert!(matches!(
        ssh_err(&d.bootstrap().await.unwrap_err()),
        SshError::ServerMissing { .. }
    ));
    let installed = d.install(&rel).await.unwrap();
    let remote = env.remote_home();
    assert_eq!(
        Path::new(&installed),
        remote.join(".local/bin/ladybirdd").as_path()
    );
    let b = d.bootstrap().await.unwrap();
    assert!(b.started);
    let mut s = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut s, b"up").await, b"pong:up");
    // Stop the stand-in.
    let sj = std::fs::read_to_string(rhome.join("server.json")).unwrap();
    let pid: String = sj.chars().filter(char::is_ascii_digit).collect();
    let _ = std::process::Command::new("kill").arg(&pid).status();
}

#[tokio::test]
async fn proxy_jump_through_second_server() {
    let env = Env::new();
    let jump = TestServer::start(env.server_cfg()).await;
    let target = TestServer::start(env.server_cfg()).await;
    env.trust(&jump);
    env.trust(&target);
    let mut j = env.endpoint(jump.port());
    j.alias = "hop".into();
    let route = Route {
        jumps: vec![j],
        ..Route::direct(env.endpoint(target.port()))
    };
    let s = Session::connect(&route, &opts()).await.unwrap();
    assert_eq!(s.exec("echo far", None).await.unwrap().stdout, b"far\n");
    assert_eq!(jump.logins.load(Ordering::Relaxed), 1);
    assert_eq!(target.logins.load(Ordering::Relaxed), 1);
    let rhome = env.dir.path().join("lbh");
    let _fake = fake_ladybirdd(&rhome);
    let mut d = Domain::new(route.clone(), opts());
    d.remote_home = Some(rhome.to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    let mut u = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut u, b"jump").await, b"pong:jump");

    // The target's key is still checked behind the hop: an unknown target is refused and the
    // question names the hop.
    let other = TestServer::start(env.server_cfg()).await;
    let mut r2 = route.clone();
    r2.target = env.endpoint(other.port());
    let e = Session::connect(&r2, &opts()).await.err().unwrap();
    match ssh_err(&e) {
        SshError::UnknownHostKey { question, .. } => {
            assert_eq!(question.via.as_deref(), Some("hop"));
            assert_eq!(question.port, other.port());
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn reconnects_after_drop() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let rhome = env.dir.path().join("lbh");
    let _fake = fake_ladybirdd(&rhome);
    let mut d = Domain::new(env.route(srv.port()), opts());
    d.remote_home = Some(rhome.to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    let mut a = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut a, b"one").await, b"pong:one");
    let old = d.session().await.unwrap();
    srv.drop_sessions();
    // The old stream ends, and the client notices the dead connection.
    let mut buf = [0u8; 8];
    let n = tokio::time::timeout(Duration::from_secs(10), a.read(&mut buf))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);
    let t = std::time::Instant::now();
    while !old.is_closed() && t.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(old.is_closed());
    let mut b = d.open_unix().await.unwrap();
    assert_eq!(roundtrip(&mut b, b"two").await, b"pong:two");
    assert_eq!(d.connects(), 2);
    assert_eq!(srv.logins.load(Ordering::Relaxed), 2);

    // Server gone for good: retries with backoff (50 + 100 + 200 ms), then the error.
    let port = srv.port();
    drop(srv);
    d.disconnect().await;
    let mut o = opts();
    o.reconnect_attempts = 3;
    let d2 = Domain::new(env.route(port), o);
    let t = std::time::Instant::now();
    assert!(d2.session().await.is_err());
    assert!(
        t.elapsed() >= Duration::from_millis(350),
        "{:?}",
        t.elapsed()
    );
}

/// A loopback TCP echo server (the "service" a forward reaches).
async fn echo_server() -> (u16, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let t = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&[b"echo:", &buf[..n]].concat()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (port, t)
}

async fn echo_through(port: u16, msg: &[u8]) -> Vec<u8> {
    let mut c = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    c.write_all(msg).await.unwrap();
    let want = msg.len() + 5;
    let mut got = Vec::new();
    let mut buf = [0u8; 256];
    tokio::time::timeout(Duration::from_secs(10), async {
        while got.len() < want {
            let n = c.read(&mut buf).await.unwrap();
            assert!(n > 0, "closed after {got:?}");
            got.extend_from_slice(&buf[..n]);
        }
    })
    .await
    .unwrap();
    got
}

async fn wait_for(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let t = std::time::Instant::now();
    while !f().await {
        assert!(t.elapsed() < Duration::from_secs(15), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn local_forward_survives_reconnect() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let (echo, _e) = echo_server().await;
    let d = Arc::new(Domain::new(env.route(srv.port()), opts()));
    let f = ForwardSpec::parse(&format!("0:127.0.0.1:{echo}")).unwrap();
    let lf = d.forward_local(&f).await.unwrap();
    assert!(lf.addr.ip().is_loopback(), "no bind address: loopback only");
    assert_eq!(echo_through(lf.addr.port(), b"one").await, b"echo:one");
    assert_eq!(d.connects(), 1);
    srv.drop_sessions();
    let old = d.session().await.ok();
    wait_for("old session closed", async || {
        old.as_ref().is_none_or(|s| s.is_closed())
    })
    .await;
    // The listener stayed; the next connection brings the session back.
    assert_eq!(echo_through(lf.addr.port(), b"two").await, b"echo:two");
    assert!(d.connects() >= 2);
    // A forward to something the remote side cannot reach fails that connection only.
    let dead = ForwardSpec::parse("0:127.0.0.1:1").unwrap();
    let lf2 = d.forward_local(&dead).await.unwrap();
    let mut c = tokio::net::TcpStream::connect(lf2.addr).await.unwrap();
    let mut b = [0u8; 4];
    let n = tokio::time::timeout(Duration::from_secs(10), c.read(&mut b))
        .await
        .unwrap()
        .unwrap_or(0);
    assert_eq!(n, 0);
    drop(lf);
    assert!(
        tokio::net::TcpStream::connect(f_addr(&lf2)).await.is_ok(),
        "the other forward still listens"
    );
}

fn f_addr(l: &LocalForward) -> std::net::SocketAddr {
    l.addr
}

#[tokio::test]
async fn remote_forward_comes_back_after_reconnect() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let (echo, _e) = echo_server().await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev = events.clone();
    let mut o = opts();
    o.events = Some(Arc::new(move |e| ev.lock().unwrap().push(e)));
    let d = Arc::new(Domain::new(env.route(srv.port()), o));
    let f = ForwardSpec::parse(&format!("0:127.0.0.1:{echo}")).unwrap();
    let port = d.add_remote_forward(&f).await.unwrap();
    assert_ne!(port, 0, "the server picked a port");
    assert_eq!(
        srv.forwards.lock().unwrap().as_slice(),
        &[("127.0.0.1".to_string(), u32::from(port))]
    );
    assert_eq!(echo_through(port, b"r1").await, b"echo:r1");
    // The server may not send us connections for ports we never asked for.
    assert_eq!(srv.open_hostile_channels().await, 0);
    let _w = d.watch(Duration::from_millis(50));
    srv.drop_sessions();
    wait_for("forward re-requested", async || {
        srv.forwards.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(
        srv.forwards.lock().unwrap()[0].1,
        u32::from(port),
        "the same remote port again"
    );
    assert_eq!(echo_through(port, b"r2").await, b"echo:r2");
    assert!(d.connects() >= 2);
    let ev = events.lock().unwrap().clone();
    assert!(
        ev.iter()
            .filter(|e| matches!(e, DomainEvent::Connected { .. }))
            .count()
            >= 2,
        "{ev:?}"
    );
}

/// An in-process ssh-agent holding `key`; returns its socket.
async fn test_agent(
    env: &Env,
    name: &str,
    key: &russh::keys::PrivateKey,
) -> (PathBuf, tokio::task::JoinHandle<()>) {
    let sock = env.dir.path().join(name);
    let t = crate::testing::start_agent(&sock, std::slice::from_ref(key)).await;
    (sock, t)
}

#[tokio::test]
async fn agent_forwarding_is_opt_in() {
    let env = Env::new();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let forwarded = random_key();
    let (sock, _agent) = test_agent(&env, "a.sock", &forwarded).await;
    // Off (the default): no request, no SSH_AUTH_SOCK, agent channels refused.
    let mut o = opts();
    o.agent = Agent::Path(sock.clone());
    let s = Session::connect(&env.route(srv.port()), &o).await.unwrap();
    let out = s
        .exec("printf '%s' \"$SSH_AUTH_SOCK\"", None)
        .await
        .unwrap();
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    assert!(s.agent_link(None).await.is_err());
    assert_eq!(srv.agent_requests.load(Ordering::Relaxed), 0);
    assert_eq!(srv.open_hostile_channels().await, 0);
    // On: the plain shell asks for it, and bootstrap mode gets a stable link to it.
    o.forward_agent = true;
    let s = Session::connect(&env.route(srv.port()), &o).await.unwrap();
    let _pty = s.open_pty("xterm", 80, 24).await.unwrap();
    wait_for("agent request", async || {
        srv.agent_requests.load(Ordering::Relaxed) >= 1
    })
    .await;
    let rhome = env.dir.path().join("rlb");
    let mut d = Domain::new(env.route(srv.port()), o.clone());
    d.agent_link = true;
    d.remote_home = Some(rhome.to_string_lossy().into_owned());
    let d = Arc::new(d);
    d.session().await.unwrap();
    let link = d.agent_socket().unwrap();
    assert_eq!(PathBuf::from(&link), rhome.join("ssh-agent.sock"));
    let ids = |p: String| async move {
        let mut c = AgentClient::connect_uds(&p).await.unwrap();
        c.request_identities().await.unwrap()
    };
    let got = ids(link.clone()).await;
    assert!(
        got.iter().any(|i| matches!(i, AgentIdentity::PublicKey { key, .. } if key.key_data() == forwarded.public_key().key_data())),
        "the forwarded agent lists our key"
    );
    // After a reconnect the same path works again (the link points at the new socket).
    srv.drop_sessions();
    wait_for("dropped", async || !d.is_live().await).await;
    d.session().await.unwrap();
    assert_eq!(d.agent_socket().as_deref(), Some(link.as_str()));
    assert!(!ids(link).await.is_empty());
}

#[tokio::test]
async fn agent_is_never_forwarded_to_jump_hosts() {
    let env = Env::new();
    let jump = TestServer::start(env.server_cfg()).await;
    let target = TestServer::start(env.server_cfg()).await;
    env.trust(&jump);
    env.trust(&target);
    let (sock, _agent) = test_agent(&env, "j.sock", &random_key()).await;
    let mut o = opts();
    o.agent = Agent::Path(sock);
    o.forward_agent = true;
    let route = Route {
        jumps: vec![env.endpoint(jump.port())],
        ..env.route(target.port())
    };
    let s = Session::connect(&route, &o).await.unwrap();
    assert!(s.agent_link(None).await.is_ok());
    assert_eq!(jump.agent_requests.load(Ordering::Relaxed), 0);
    assert_eq!(target.agent_requests.load(Ordering::Relaxed), 1);
    assert_eq!(
        jump.open_hostile_channels().await,
        0,
        "the hop gets nothing"
    );
}

#[tokio::test]
async fn two_hop_proxy_jump() {
    let env = Env::new();
    let a = TestServer::start(env.server_cfg()).await;
    let b = TestServer::start(env.server_cfg()).await;
    let t = TestServer::start(env.server_cfg()).await;
    for s in [&a, &b, &t] {
        env.trust(s);
    }
    let mut ja = env.endpoint(a.port());
    ja.alias = "a".into();
    let mut jb = env.endpoint(b.port());
    jb.alias = "b".into();
    let route = Route {
        jumps: vec![ja, jb.clone()],
        ..env.route(t.port())
    };
    assert_eq!(route.via().as_deref(), Some("a -> b"));
    let s = Session::connect(&route, &opts()).await.unwrap();
    assert_eq!(s.exec("echo far", None).await.unwrap().stdout, b"far\n");
    for srv in [&a, &b, &t] {
        assert_eq!(srv.logins.load(Ordering::Relaxed), 1);
    }
    // An unknown key on the second hop: refused, named, and the question says "through a".
    let c = TestServer::start(env.server_cfg()).await;
    let mut jc = env.endpoint(c.port());
    jc.alias = "c".into();
    let mut r2 = route.clone();
    r2.jumps[1] = jc;
    let e = Session::connect(&r2, &opts()).await.err().unwrap();
    assert!(format!("{e:#}").contains("ProxyJump c"), "{e:#}");
    match ssh_err(&e) {
        SshError::UnknownHostKey { question, .. } => {
            assert_eq!(question.via.as_deref(), Some("a"));
            assert_eq!(question.port, c.port());
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn passphrase_is_asked_then_cached() {
    let env = Env::new();
    // An encrypted copy of the test key (bcrypt-pbkdf, 1 round: fast in debug builds).
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
    let enc = env
        .key
        .encrypt_with(
            Cipher::Aes256Ctr,
            Kdf::Bcrypt {
                salt: b"0123456789abcdef".to_vec(),
                rounds: 1,
            },
            7,
            "right",
        )
        .unwrap();
    let path = env.dir.path().join("id_locked");
    crate::write_private(&path, enc.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    let srv = TestServer::start(env.server_cfg()).await;
    env.trust(&srv);
    let mut ep = env.endpoint(srv.port());
    ep.identity_files = vec![path.clone()];
    let route = Route::direct(ep);
    // No prompt: skipped with a hint.
    let e = Session::connect(&route, &opts()).await.err().unwrap();
    assert!(format!("{e}").contains("ssh-add"), "{e}");
    // A wrong answer, then the right one; the next connection does not ask.
    let asked = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let a = asked.clone();
    let answers = Arc::new(Mutex::new(vec!["right".to_string(), "wrong".to_string()]));
    let mut o = opts();
    o.passphrase = Some(Arc::new(move |p| {
        a.lock().unwrap().push(p);
        let next = answers.lock().unwrap().pop();
        Box::pin(async move { next })
    }));
    Session::connect(&route, &o).await.unwrap();
    assert_eq!(
        asked.lock().unwrap().as_slice(),
        &[path.clone(), path.clone()]
    );
    assert_eq!(o.keys.len(), 1);
    Session::connect(&route, &o).await.unwrap();
    assert_eq!(asked.lock().unwrap().len(), 2, "cached: not asked again");
    // Every answer wrong (three tries), or skipped: auth fails naming the file only.
    let mut o2 = opts();
    o2.passphrase = Some(Arc::new(|_| Box::pin(async { Some("bad".to_string()) })));
    let e = Session::connect(&route, &o2).await.err().unwrap();
    assert!(format!("{e}").contains("wrong passphrase"), "{e}");
    o2.passphrase = Some(Arc::new(|_| Box::pin(async { None })));
    let e = Session::connect(&route, &o2).await.err().unwrap();
    assert!(format!("{e}").contains("skipped"), "{e}");
}

#[test]
fn route_follows_openssh_proxyjump() {
    let home = Path::new("/home/me");
    let cfg = SshConfig::parse(
        "Host t\n ProxyJump a,b\n LocalForward 8080 web:80\n RemoteForward 9000 localhost:3000\n ForwardAgent yes\n\
         Host a\n HostName a.internal\n ProxyJump z\n\
         Host b\n ProxyJump ignored\n ProxyCommand nc %h %p\n\
         Host z\n User zu\n\
         Host loop1\n ProxyJump loop2\n\
         Host loop2\n ProxyJump loop1\n\
         Host self\n ProxyJump self\n\
         Host long\n ProxyJump h1,h2,h3,h4,h5,h6,h7,h8,h9\n\
         Host pc\n ProxyCommand nc %h %p\n",
        home,
    );
    let r = Route::resolve_in("t", &cfg, None, None, home).unwrap();
    let names: Vec<&str> = r.jumps.iter().map(|j| j.alias.as_str()).collect();
    assert_eq!(
        names,
        ["z", "a", "b"],
        "the first hop's own ProxyJump comes first"
    );
    assert_eq!(r.jumps[0].user, "zu");
    assert_eq!(r.jumps[1].host, "a.internal");
    assert_eq!(r.via().as_deref(), Some("z -> a -> b"));
    assert!(r.config_forward_agent);
    assert_eq!(r.local_forwards[0].to_string(), "8080:web:80");
    assert_eq!(r.remote_forwards[0].host, "localhost");
    // -J replaces the config's ProxyJump (and a ProxyCommand), `none` removes it.
    let r = Route::resolve_jump_in("t", &cfg, None, None, Some("none"), home).unwrap();
    assert!(r.jumps.is_empty());
    let r = Route::resolve_jump_in("pc", &cfg, None, None, Some("x,y"), home).unwrap();
    let names: Vec<&str> = r.jumps.iter().map(|j| j.alias.as_str()).collect();
    assert_eq!(names, ["x", "y"]);
    for bad in ["loop1", "self"] {
        let e = Route::resolve_in(bad, &cfg, None, None, home).unwrap_err();
        assert!(format!("{e:#}").contains("loops"), "{bad}: {e:#}");
    }
    let e = Route::resolve_in("long", &cfg, None, None, home).unwrap_err();
    assert!(format!("{e:#}").contains("longer than"), "{e:#}");
}

#[tokio::test]
async fn a_silent_server_times_out_and_a_slow_answer_does_not() {
    let env = Env::new();
    let prompt = |answer_after: Duration| -> HostKeyPrompt {
        Arc::new(move |_q| {
            Box::pin(async move {
                tokio::time::sleep(answer_after).await;
                true
            })
        })
    };
    // Accepts, and never says a word.
    let mute = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = mute.local_addr().unwrap().port();
    let held = tokio::spawn(async move { mute.accept().await });
    let mut ep = env.endpoint(port);
    ep.connect_timeout = Some(Duration::from_secs(1));
    let mut o = opts();
    o.prompt = Some(prompt(Duration::ZERO));
    let t = std::time::Instant::now();
    let e = Session::connect(&Route::direct(ep), &o)
        .await
        .err()
        .unwrap();
    assert!(format!("{e:#}").contains("timed out"), "{e:#}");
    assert!(t.elapsed() < Duration::from_secs(8), "{:?}", t.elapsed());
    drop(held);
    // The user takes longer than ConnectTimeout to compare the fingerprint.
    let srv = TestServer::start(env.server_cfg()).await;
    let mut ep = env.endpoint(srv.port());
    ep.connect_timeout = Some(Duration::from_secs(1));
    o.prompt = Some(prompt(Duration::from_millis(2500)));
    let s = Session::connect(&Route::direct(ep), &o).await.unwrap();
    assert_eq!(s.exec("echo hi", None).await.unwrap().stdout, b"hi\n");
}

#[test]
fn route_from_config() {
    let home = Path::new("/home/me");
    let cfg = SshConfig::parse(
        "Host box\n HostName box.internal\n User u\n Port 2200\n IdentityFile %d/.ssh/id_%h\n ProxyJump j@hop:2201\n\
         ConnectTimeout 1m\n ServerAliveInterval 0\n\
         Host hop\n HostName hop.internal\n IdentitiesOnly yes\n ConnectTimeout 0\n ServerAliveInterval 20\n\
         Host pc\n ProxyCommand nc %h %p\n",
        home,
    );
    let r = Route::resolve_in("box", &cfg, None, None, home).unwrap();
    assert_eq!(r.target.host, "box.internal");
    assert_eq!(r.target.port, 2200);
    assert_eq!(r.target.user, "u");
    assert_eq!(
        r.target.identity_files,
        vec![PathBuf::from("/home/me/.ssh/id_box.internal")]
    );
    assert_eq!(
        r.target.known_hosts[0],
        PathBuf::from("/home/me/.ssh/known_hosts")
    );
    assert_eq!(r.jumps.len(), 1);
    let j = r.jumps[0].clone();
    assert_eq!(
        (j.host.as_str(), j.port, j.user.as_str()),
        ("hop.internal", 2201, "j")
    );
    assert!(j.identities_only);
    assert_eq!(j.alias, "j@hop:2201");
    // Each hop has its own times; 0 is "no keepalive" and "the usual timeout".
    let o = ConnectOptions::default();
    assert_eq!(r.target.connect_timeout(&o), Duration::from_secs(60));
    assert_eq!(r.target.keepalive(&o), None);
    assert_eq!(j.connect_timeout(&o), o.connect_timeout);
    assert_eq!(j.keepalive(&o), Some(Duration::from_secs(20)));
    assert_eq!(j.identity_files.len(), 3, "defaults: ed25519, ecdsa, rsa");
    // CLI overrides beat the config.
    let r = Route::resolve_in("box", &cfg, Some(1), Some("cli"), home).unwrap();
    assert_eq!((r.target.port, r.target.user.as_str()), (1, "cli"));
    let r = Route::resolve_in("x@plain:23", &cfg, None, None, home).unwrap();
    assert_eq!(
        (
            r.target.host.as_str(),
            r.target.port,
            r.target.user.as_str()
        ),
        ("plain", 23, "x")
    );
    assert!(r.jumps.is_empty());
    let e = Route::resolve_in("pc", &cfg, None, None, home).unwrap_err();
    assert!(e.to_string().contains("ProxyCommand"));
}
