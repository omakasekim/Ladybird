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
            .tempdir_in("/tmp")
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
        }
    }

    fn route(&self, port: u16) -> Route {
        Route {
            target: self.endpoint(port),
            jump: None,
        }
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
    let route = Route {
        target: ep,
        jump: None,
    };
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
    assert!(d.session().await.is_err());
    assert!(t.elapsed() < Duration::from_millis(1500));
    assert_eq!(srv.accepted.load(Ordering::Relaxed), 2);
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
        target: env.endpoint(target.port()),
        jump: Some(j),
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

#[test]
fn route_from_config() {
    let home = Path::new("/home/me");
    let cfg = SshConfig::parse(
        "Host box\n HostName box.internal\n User u\n Port 2200\n IdentityFile %d/.ssh/id_%h\n ProxyJump j@hop:2201\n\
         Host hop\n HostName hop.internal\n IdentitiesOnly yes\n\
         Host two\n ProxyJump a,b\n\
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
    let j = r.jump.unwrap();
    assert_eq!(
        (j.host.as_str(), j.port, j.user.as_str()),
        ("hop.internal", 2201, "j")
    );
    assert!(j.identities_only);
    assert_eq!(j.alias, "j@hop:2201");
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
    assert!(r.jump.is_none());
    assert!(Route::resolve_in("two", &cfg, None, None, home).is_err());
    let e = Route::resolve_in("pc", &cfg, None, None, home).unwrap_err();
    assert!(e.to_string().contains("ProxyCommand"));
}
