//! The native client against a real OpenSSH `sshd` ([`crate::testing::openssh`]): a private,
//! unprivileged process on loopback with keys made per test. Skipped (with a message) where no
//! sshd is installed.

use super::*;
use crate::testing::openssh::{self, KeyFormat, KeyType, Options, SshAgent, Sshd};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A test directory with a client key, a known_hosts file and a private sshd.
struct Rig {
    // Dropped in this order: the server stops before its files go away.
    srv: Sshd,
    known_hosts: PathBuf,
    key: PathBuf,
    user: String,
    dir: tempfile::TempDir,
}

fn tempdir() -> tempfile::TempDir {
    // Short: Unix socket paths under it must stay below 104 bytes.
    tempfile::Builder::new()
        .prefix("lbo")
        .tempdir_in(lb_common::testdir::short_root())
        .unwrap()
}

fn public(key: &Path) -> String {
    let mut p = key.as_os_str().to_owned();
    p.push(".pub");
    std::fs::read_to_string(PathBuf::from(p)).unwrap()
}

impl Rig {
    /// `None` when there is no sshd here (already reported).
    fn new(test: &str, config: &[&str]) -> Option<Rig> {
        Rig::with(test, config, &[KeyType::Ed25519])
    }

    fn with(test: &str, config: &[&str], host_keys: &[KeyType]) -> Option<Rig> {
        let bin = openssh::find(test)?;
        let dir = tempdir();
        let key = dir.path().join("id");
        openssh::keygen(&key, KeyType::Ed25519, KeyFormat::OpenSsh, "").unwrap();
        let sdir = dir.path().join("s");
        std::fs::create_dir(&sdir).unwrap();
        let srv = Sshd::start(
            &bin,
            &sdir,
            &Options {
                host_keys: host_keys.to_vec(),
                authorized: public(&key),
                config: config.iter().map(|s| s.to_string()).collect(),
            },
        )
        .unwrap();
        let rig = Rig {
            known_hosts: dir.path().join("known_hosts"),
            key,
            user: openssh::user().unwrap(),
            srv,
            dir,
        };
        std::fs::write(
            &rig.known_hosts,
            rig.srv.known_hosts("127.0.0.1", host_keys[0]).unwrap(),
        )
        .unwrap();
        Some(rig)
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint {
            alias: "real".into(),
            host: "127.0.0.1".into(),
            port: self.srv.port(),
            user: self.user.clone(),
            identity_files: vec![self.key.clone()],
            identities_only: false,
            known_hosts: vec![self.known_hosts.clone()],
            ..Default::default()
        }
    }

    fn route(&self) -> Route {
        Route::direct(self.endpoint())
    }

    async fn session(&self) -> Session {
        match Session::connect(&self.route(), &opts()).await {
            Ok(s) => s,
            Err(e) => panic!("{e:#}\n{}", self.srv.log()),
        }
    }
}

fn opts() -> ConnectOptions {
    ConnectOptions {
        agent: Agent::Off,
        connect_timeout: Duration::from_secs(20),
        backoff_initial: Duration::from_millis(50),
        backoff_max: Duration::from_millis(400),
        reconnect_attempts: 20,
        ..Default::default()
    }
}

fn sha256(data: &[u8]) -> String {
    known_hosts::fingerprint(data)
}

/// Bytes no compressor or repeated-block bug can hide behind.
fn noise(n: usize) -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut v = Vec::with_capacity(n + 8);
    while v.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(n);
    v
}

async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(90), f)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

async fn eventually(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let t = std::time::Instant::now();
    while !f().await {
        assert!(t.elapsed() < Duration::from_secs(30), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

async fn echo_server() -> (u16, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let t = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    (port, t)
}

/// Send `msg` through a forward and read it back.
async fn echoes(port: u16, msg: &[u8]) -> bool {
    let go = async {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .ok()?;
        s.write_all(msg).await.ok()?;
        let mut b = vec![0u8; msg.len()];
        s.read_exact(&mut b).await.ok()?;
        (b == msg).then_some(())
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(20), go).await,
        Ok(Some(()))
    )
}

/// A PTY channel read in steps: what arrives after the text waited for stays for the next step.
struct Term {
    ch: Channel<Msg>,
    rest: String,
}

impl Term {
    fn new(ch: Channel<Msg>) -> Term {
        Term {
            ch,
            rest: String::new(),
        }
    }

    async fn send(&self, line: &str) {
        self.ch.data(line.as_bytes()).await.unwrap();
    }

    /// Output up to and including `needle`.
    async fn until(&mut self, needle: &str) -> String {
        let read = async {
            loop {
                if let Some(i) = self.rest.find(needle) {
                    let tail = self.rest.split_off(i + needle.len());
                    return Some(std::mem::replace(&mut self.rest, tail));
                }
                match self.ch.wait().await? {
                    ChannelMsg::Data { data } => {
                        self.rest.push_str(&String::from_utf8_lossy(&data));
                    }
                    _ => continue,
                }
            }
        };
        match tokio::time::timeout(Duration::from_secs(20), read).await {
            Ok(Some(got)) => got,
            end => panic!("waiting for {needle:?} ({end:?}), got {:?}", self.rest),
        }
    }
}

// ------------------------------------------------------------------ the harness itself

/// Nothing in the effective config points at the real home, and it is loopback and keys only.
#[test]
fn harness_stays_private() {
    let Some(r) = Rig::new("harness_stays_private", &[]) else {
        return;
    };
    let cfg = r.srv.effective_config().unwrap().to_ascii_lowercase();
    let has = |l: &str| cfg.lines().any(|x| x == l);
    assert!(
        has(&format!("listenaddress 127.0.0.1:{}", r.srv.port())),
        "{cfg}"
    );
    assert_eq!(
        cfg.lines()
            .filter(|l| l.starts_with("listenaddress"))
            .count(),
        1
    );
    for l in [
        "passwordauthentication no",
        "kbdinteractiveauthentication no",
        "hostbasedauthentication no",
        "permituserrc no",
        "permituserenvironment no",
        "ignoreuserknownhosts yes",
        "allowagentforwarding no",
        "authenticationmethods publickey",
    ] {
        assert!(has(l), "{l} missing in {cfg}");
    }
    assert!(!cfg.contains("/.ssh"), "{cfg}");
    let keys = format!("authorizedkeysfile {}", r.dir.path().display()).to_ascii_lowercase();
    assert!(cfg.contains(&keys), "{cfg}");
}

/// sshd stops when the test panics, and when the test runner itself is killed (the
/// supervisor's pipe closes).
#[test]
fn harness_stops_sshd_by_pid() {
    let Some(r) = Rig::new("harness_stops_sshd_by_pid", &[]) else {
        return;
    };
    let pid = r.srv.pid().unwrap();
    assert!(openssh::is_running(pid));
    let port = r.srv.port();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = r;
        std::panic::resume_unwind(Box::new("a failing test"));
    }));
    assert!(caught.is_err());
    assert!(!openssh::is_running(pid), "sshd survived a panic");
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    let mut r = Rig::new("harness_stops_sshd_by_pid", &[]).unwrap();
    let pid = r.srv.pid().unwrap();
    r.srv.abandon();
    let t = std::time::Instant::now();
    while openssh::is_running(pid) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "sshd outlived its pipe"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ------------------------------------------------------------------ keys

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_client_and_host_key_type() {
    let Some(r) = Rig::with("every_client_and_host_key_type", &[], &KeyType::ALL) else {
        return;
    };
    let mut authorized = String::new();
    let mut keys = Vec::new();
    for k in KeyType::ALL {
        let path = r.dir.path().join(format!("id_{k:?}"));
        openssh::keygen(&path, k, KeyFormat::OpenSsh, "").unwrap();
        authorized.push_str(&public(&path));
        keys.push((k, path));
    }
    std::fs::write(r.dir.path().join("s/authorized_keys"), authorized).unwrap();
    for (kind, path) in keys {
        // known_hosts has only this type: the server must be asked for it, as ssh does, and
        // not for its Ed25519 key (which would look like an unknown host).
        std::fs::write(
            &r.known_hosts,
            r.srv.known_hosts("127.0.0.1", kind).unwrap(),
        )
        .unwrap();
        let mut ep = r.endpoint();
        ep.identity_files = vec![path];
        let s = Session::connect(&Route::direct(ep), &opts())
            .await
            .unwrap_or_else(|e| panic!("{kind:?}: {e:#}\n{}", r.srv.log()));
        let out = s.exec("echo ok", None).await.unwrap();
        assert_eq!(
            (out.status, out.stdout),
            (Some(0), b"ok\n".to_vec()),
            "{kind:?}"
        );
        s.close().await;
    }
}

/// sshd also logs the signature algorithm it accepted at DEBUG level: RSA must be SHA-2.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rsa_uses_sha2_signatures() {
    for alg in ["rsa-sha2-256", "rsa-sha2-512"] {
        let Some(r) = Rig::with(
            "rsa_uses_sha2_signatures",
            &[
                &format!("PubkeyAcceptedAlgorithms {alg}"),
                &format!("HostKeyAlgorithms {alg}"),
            ],
            &[KeyType::Rsa3072],
        ) else {
            return;
        };
        let id = r.dir.path().join("id_rsa");
        openssh::keygen(&id, KeyType::Rsa3072, KeyFormat::OpenSsh, "").unwrap();
        std::fs::write(r.dir.path().join("s/authorized_keys"), public(&id)).unwrap();
        let mut ep = r.endpoint();
        ep.identity_files = vec![id];
        let s = Session::connect(&Route::direct(ep), &opts())
            .await
            .unwrap_or_else(|e| panic!("{alg}: {e:#}\n{}", r.srv.log()));
        assert_eq!(
            s.exec("echo ok", None).await.unwrap().stdout,
            b"ok\n",
            "{alg}"
        );
    }
}

/// Log in with `id` only, answering a passphrase question wrong once. Returns how often it was
/// asked.
async fn login_with(r: &Rig, id: &Path, pass: &'static str) -> Result<u32> {
    std::fs::write(r.dir.path().join("s/authorized_keys"), public(id)).unwrap();
    let mut ep = r.endpoint();
    ep.identity_files = vec![id.to_path_buf()];
    let asked = Arc::new(AtomicU32::new(0));
    let mut o = opts();
    let n = asked.clone();
    o.passphrase = Some(Arc::new(move |_| {
        let first = n.fetch_add(1, Ordering::Relaxed) == 0;
        Box::pin(async move { Some(if first { "wrong" } else { pass }.to_string()) })
    }));
    let s = Session::connect(&Route::direct(ep), &o).await?;
    assert_eq!(s.exec("echo ok", None).await?.stdout, b"ok\n");
    Ok(asked.load(Ordering::Relaxed))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn encrypted_and_older_key_files() {
    let Some(r) = Rig::new("encrypted_and_older_key_files", &[]) else {
        return;
    };
    const PASS: &str = "correct horse";
    for (i, (kind, format)) in [
        (KeyType::Ed25519, KeyFormat::OpenSsh),
        (KeyType::Ecdsa256, KeyFormat::OpenSsh),
        (KeyType::Ecdsa521, KeyFormat::OpenSsh),
        (KeyType::Rsa3072, KeyFormat::OpenSsh),
        // What ssh-keygen wrote before 7.8, so what many people still have as id_rsa.
        (KeyType::Rsa3072, KeyFormat::Pem),
        (KeyType::Ecdsa256, KeyFormat::Pem),
        (KeyType::Ecdsa384, KeyFormat::Pem),
        (KeyType::Ecdsa521, KeyFormat::Pem),
        // How these are encrypted, and how the curve is written, depends on the crypto library
        // ssh-keygen was built with.
        (KeyType::Rsa3072, KeyFormat::Pkcs8),
        (KeyType::Ecdsa256, KeyFormat::Pkcs8),
        (KeyType::Ecdsa384, KeyFormat::Pkcs8),
        (KeyType::Ecdsa521, KeyFormat::Pkcs8),
    ]
    .into_iter()
    .enumerate()
    {
        for (pass, want) in [("", 0), (PASS, 2)] {
            let id = r.dir.path().join(format!("e{i}{}", pass.len()));
            openssh::keygen(&id, kind, format, pass).unwrap();
            match login_with(&r, &id, PASS).await {
                Ok(asked) => assert_eq!(asked, want, "{kind:?} {format:?}"),
                Err(e) => panic!("{kind:?} {format:?} with passphrase {pass:?}: {e:#}"),
            }
        }
    }
    // Encrypted with single DES: the error says that the file (not the passphrase) is the
    // problem, nobody is asked for a passphrase that cannot help, and the advice works.
    let id = r.dir.path().join("des");
    openssh::keygen(&id, KeyType::Rsa3072, KeyFormat::Pem, "").unwrap();
    let out = r.dir.path().join("des.p8");
    let made = std::process::Command::new("/usr/bin/openssl")
        .args(["pkcs8", "-topk8", "-v1", "PBE-MD5-DES", "-passout"])
        .arg(format!("pass:{PASS}"))
        .arg("-in")
        .arg(&id)
        .arg("-out")
        .arg(&out)
        .output();
    if made.is_ok_and(|o| o.status.success()) {
        std::fs::write(&id, std::fs::read(&out).unwrap()).unwrap();
        let e = format!("{:#}", login_with(&r, &id, PASS).await.unwrap_err());
        assert!(
            e.contains("the file's encryption is not supported; `ssh-keygen -p -f`"),
            "{e}"
        );
        openssh::convert_key(&id, PASS).unwrap();
        assert_eq!(login_with(&r, &id, PASS).await.unwrap(), 2);
    } else {
        println!("SKIP: this openssl cannot encrypt with single DES");
    }
    // Not a key at all.
    let id = r.dir.path().join("text");
    std::fs::write(&id, "hello\n").unwrap();
    std::fs::write(r.dir.path().join("text.pub"), public(&r.key)).unwrap();
    let e = login_with(&r, &id, PASS).await.unwrap_err();
    assert!(format!("{e:#}").contains("not a private key file"), "{e:#}");
}

// ------------------------------------------------------------------ host keys

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_host_key_is_refused_before_auth() {
    let Some(mut r) = Rig::new("changed_host_key_is_refused_before_auth", &[]) else {
        return;
    };
    r.session().await.close().await;
    r.srv.new_host_keys(&[KeyType::Ed25519]).unwrap();
    r.srv.restart().unwrap();
    let mut o = opts();
    o.prompt = Some(Arc::new(|_| {
        panic!("a changed key is never a yes/no question")
    }));
    let e = Session::connect(&r.route(), &o).await.err().unwrap();
    let Some(SshError::HostKeyChanged { question, line, .. }) = e.downcast_ref() else {
        panic!("{e:#}");
    };
    assert_eq!(*line, 1);
    let log = r.srv.log();
    assert!(
        !log.contains("Accepted"),
        "no login against a changed key: {log}"
    );
    // Another key type on record does not hide the change behind "unknown host".
    assert_eq!(question.replace().unwrap(), 1);
    assert_eq!(
        r.session()
            .await
            .exec("echo ok", None)
            .await
            .unwrap()
            .stdout,
        b"ok\n"
    );
}

/// A server that has a recorded key type AND others: never "unknown", never a prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_key_of_the_recorded_type_is_not_hidden_by_another_type() {
    let Some(r) = Rig::with(
        "a_changed_key_of_the_recorded_type_is_not_hidden_by_another_type",
        &[],
        &[KeyType::Ed25519, KeyType::Rsa3072],
    ) else {
        return;
    };
    // The RSA key on record is not the server's.
    let other = r.dir.path().join("other_rsa");
    openssh::keygen(&other, KeyType::Rsa3072, KeyFormat::OpenSsh, "").unwrap();
    let line = format!("[127.0.0.1]:{} {}", r.srv.port(), public(&other));
    std::fs::write(&r.known_hosts, line).unwrap();
    let e = Session::connect(&r.route(), &opts()).await.err().unwrap();
    assert!(
        matches!(e.downcast_ref(), Some(SshError::HostKeyChanged { .. })),
        "{e:#}"
    );
}

/// Servers limited to NIST curves (FIPS mode) and to one cipher/MAC family.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restricted_algorithms() {
    let mut failed = Vec::new();
    for cfg in [
        vec!["KexAlgorithms ecdh-sha2-nistp256"],
        vec!["KexAlgorithms ecdh-sha2-nistp384"],
        vec!["KexAlgorithms ecdh-sha2-nistp521"],
        vec!["KexAlgorithms curve25519-sha256@libssh.org"],
        vec!["Ciphers aes256-gcm@openssh.com"],
        vec!["Ciphers aes128-gcm@openssh.com"],
        vec!["Ciphers aes128-ctr", "MACs hmac-sha2-256"],
        vec!["Ciphers aes256-ctr", "MACs hmac-sha2-512-etm@openssh.com"],
        vec!["Ciphers chacha20-poly1305@openssh.com"],
        vec!["Compression no"],
    ] {
        let Some(r) = Rig::new("restricted_algorithms", &cfg) else {
            return;
        };
        match Session::connect(&r.route(), &opts()).await {
            Ok(s) => assert_eq!(s.exec("echo ok", None).await.unwrap().stdout, b"ok\n"),
            Err(e) => failed.push(format!("{cfg:?}: {e:#}")),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

// ------------------------------------------------------------------ exec

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_status_stderr_stdin_and_signals() {
    let Some(r) = Rig::new("exec_status_stderr_stdin_and_signals", &[]) else {
        return;
    };
    let s = r.session().await;
    let out = s
        .exec("echo out; echo err >&2; exit 7", None)
        .await
        .unwrap();
    assert_eq!(out.stdout, b"out\n");
    assert_eq!(out.stderr, b"err\n");
    assert_eq!((out.status, out.signal.as_deref()), (Some(7), None));
    let input = r.dir.path().join("in");
    let data = noise(3 << 20);
    std::fs::write(&input, &data).unwrap();
    let out = within("stdin", s.exec("wc -c; exit 0", Some(&input)))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        data.len().to_string()
    );
    // Killed by a signal: no exit status, but the signal's name.
    let out = within("signal", s.exec("sh -c 'kill -TERM $$'; exit 3", None))
        .await
        .unwrap();
    assert_eq!((out.status, out.signal.as_deref()), (Some(3), None));
    let out = within("signal", s.exec("exec sh -c 'kill -KILL $$'", None))
        .await
        .unwrap();
    assert_eq!((out.status, out.signal.as_deref()), (None, Some("KILL")));
    // Our locale arrives (this sshd accepts LANG and LC_*).
    if let Ok(lang) = std::env::var("LANG")
        && !lang.is_empty()
    {
        let out = s.exec("printf %s \"$LANG\"", None).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), lang);
    }
    // HOME is the test's, so nothing here reads the user's dotfiles.
    let out = s.exec("echo $HOME", None).await.unwrap();
    assert_eq!(
        PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()),
        r.srv.home()
    );
}

/// 64 MiB down and 32 MiB up, byte for byte, with a consumer slower than the wire for a while.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn large_output_and_input_arrive_intact() {
    let Some(r) = Rig::new("large_output_and_input_arrive_intact", &[]) else {
        return;
    };
    transfer(&r).await;
}

/// The same with the server asking for new keys every megabyte, and us asking too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rekeying_during_transfers_loses_nothing() {
    let Some(r) = Rig::new(
        "rekeying_during_transfers_loses_nothing",
        &["RekeyLimit 1M", "LogLevel DEBUG1"],
    ) else {
        return;
    };
    transfer(&r).await;
    let n = r.srv.log().matches("set_newkeys").count() / 2;
    assert!(n >= 40, "only {n} key exchanges");
}

async fn transfer(r: &Rig) {
    let s = Arc::new(r.session().await);
    let data = noise(64 << 20);
    let file = r.dir.path().join("big");
    std::fs::write(&file, &data).unwrap();
    let want = sha256(&data);
    let down = async {
        let mut ch = s.handle.channel_open_session().await.unwrap();
        ch.exec(true, format!("cat {}", file.display()).as_bytes())
            .await
            .unwrap();
        let mut got = Vec::with_capacity(data.len());
        let mut status = None;
        while let Some(m) = ch.wait().await {
            match m {
                ChannelMsg::Data { data } => {
                    if got.len() < (4 << 20) {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    got.extend_from_slice(&data);
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                _ => {}
            }
        }
        assert_eq!(got.len(), data.len());
        assert_eq!(sha256(&got), want);
        assert_eq!(status, Some(0));
    };
    let up_file = r.dir.path().join("up");
    std::fs::write(&up_file, &data[..32 << 20]).unwrap();
    let copy = r.dir.path().join("copy");
    let up = async {
        let out = s
            .exec(
                &format!("cat > {}; echo done", copy.display()),
                Some(&up_file),
            )
            .await
            .unwrap();
        assert_eq!(out.stdout, b"done\n");
        assert_eq!(out.status, Some(0));
    };
    // A small interactive exchange must get through meanwhile, and we ask for new keys as well.
    let small = async {
        for i in 0..20 {
            let out = s.exec(&format!("echo {i}"), None).await.unwrap();
            assert_eq!(out.stdout, format!("{i}\n").into_bytes());
            s.handle.rekey_soon().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    within("transfer", async { tokio::join!(down, up, small) }).await;
    assert_eq!(
        sha256(&std::fs::read(&copy).unwrap()),
        sha256(&data[..32 << 20])
    );
}

// ------------------------------------------------------------------ PTY

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pty_size_resize_modes_and_exit_status() {
    let Some(r) = Rig::new("pty_size_resize_modes_and_exit_status", &[]) else {
        return;
    };
    let s = r.session().await;
    let mut ch = Term::new(s.open_pty("xterm-256color", 100, 30).await.unwrap());
    // The login shell, whichever it is; `sh` gives the same prompt everywhere.
    ch.send("exec env PS1='re''ady> ' sh\r").await;
    ch.until("ready> ").await;
    ch.send("echo $TERM; stty size; stty -a | tr ' ;' '\\n\\n' | grep iut''f8\r")
        .await;
    let got = ch.until("iutf8\r\n").await;
    assert!(got.contains("xterm-256color\r\n"), "{got:?}");
    assert!(got.contains("30 100\r\n"), "{got:?}");
    // Erase in cooked mode takes a whole Korean syllable, not a byte of it.
    assert!(
        got.contains("\niutf8") && !got.contains("-iutf8"),
        "{got:?}"
    );
    ch.until("ready> ").await;
    // The size changes, and the program in the foreground is told.
    ch.send("sh -c 'trap \"echo re\"\"sized; exit\" WINCH; echo wai\"\"ting; while :; do sleep 0.1; done'\r").await;
    ch.until("waiting\r\n").await;
    ch.ch.window_change(133, 41, 0, 0).await.unwrap();
    ch.until("resized\r\n").await;
    ch.until("ready> ").await;
    ch.send("stty size\r").await;
    ch.until("41 133\r\n").await;
    ch.send("exit 5\r").await;
    let mut status = None;
    within("exit", async {
        while let Some(m) = ch.ch.wait().await {
            if let ChannelMsg::ExitStatus { exit_status } = m {
                status = Some(exit_status);
            }
        }
    })
    .await;
    assert_eq!(status, Some(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_pty_is_an_error() {
    let Some(r) = Rig::new("a_refused_pty_is_an_error", &["PermitTTY no"]) else {
        return;
    };
    let s = r.session().await;
    let Err(e) = s.open_pty("xterm", 80, 24).await else {
        panic!("a shell without a terminal");
    };
    assert!(format!("{e:#}").contains("terminal"), "{e:#}");
    // The connection itself is fine.
    assert_eq!(s.exec("echo ok", None).await.unwrap().stdout, b"ok\n");
}

// ------------------------------------------------------------------ forwards

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_and_remote_forwards() {
    let Some(r) = Rig::new("local_and_remote_forwards", &[]) else {
        return;
    };
    let d = Arc::new(Domain::new(r.route(), opts()));
    let (port, _echo) = echo_server().await;
    let l = d
        .forward_local(&ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap())
        .await
        .unwrap();
    let rp = d
        .add_remote_forward(&ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap())
        .await
        .unwrap();
    assert_ne!(rp, 0);
    let big = noise(5 << 20);
    for p in [l.addr.port(), rp] {
        assert!(echoes(p, b"hello").await, "{}", r.srv.log());
        // More than one flow-control window, both ways at once.
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", p))
            .await
            .unwrap();
        let (mut rd, mut wr) = s.split();
        let mut back = vec![0u8; big.len()];
        within("5 MiB through a forward", async {
            let (w, r) = tokio::join!(wr.write_all(&big), rd.read_exact(&mut back));
            w.unwrap();
            r.unwrap();
        })
        .await;
        assert_eq!(sha256(&back), sha256(&big));
    }
    // Many connections at once.
    let mut all = Vec::new();
    for i in 0..40 {
        let p = if i % 2 == 0 { l.addr.port() } else { rp };
        all.push(tokio::spawn(async move {
            echoes(p, format!("c{i}").as_bytes()).await
        }));
    }
    for t in all {
        assert!(t.await.unwrap());
    }
    // A destination nobody listens on: that connection ends, the forward stays.
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = dead.local_addr().unwrap().port();
    drop(dead);
    let l2 = d
        .forward_local(&ForwardSpec::parse(&format!("0:127.0.0.1:{dead_port}")).unwrap())
        .await
        .unwrap();
    assert!(!echoes(l2.addr.port(), b"x").await);
    assert!(echoes(l.addr.port(), b"still here").await);
    assert_eq!(d.connects(), 1);
}

/// A port someone else holds on the host is an error that names the forward.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_taken_remote_port_is_reported() {
    let Some(r) = Rig::new("a_taken_remote_port_is_reported", &[]) else {
        return;
    };
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let s = r.session().await;
    let f = ForwardSpec::parse(&format!("{port}:127.0.0.1:9")).unwrap();
    let e = s.remote_forward(&f).await.unwrap_err();
    assert!(format!("{e:#}").contains(&format!("-R {port}")), "{e:#}");
    drop(held);
    // Free again (a process another test is just starting may still hold a copy for a moment).
    eventually(
        "the port is ours",
        async || matches!(s.remote_forward(&f).await, Ok(p) if p == port),
    )
    .await;
}

// ------------------------------------------------------------------ jumps, agents

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_hop_proxy_jump() {
    let (Some(a), Some(b), Some(c)) = (
        Rig::new("two_hop_proxy_jump", &[]),
        Rig::new("two_hop_proxy_jump", &[]),
        Rig::new("two_hop_proxy_jump", &[]),
    ) else {
        return;
    };
    let route = Route {
        target: c.endpoint(),
        jumps: vec![a.endpoint(), b.endpoint()],
        ..Route::default()
    };
    let s = Session::connect(&route, &opts()).await.unwrap();
    let out = s.exec("echo $SSH_CONNECTION", None).await.unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .ends_with(&format!(" {}", c.srv.port())),
        "{out:?}"
    );
    let file = c.dir.path().join("f");
    let data = noise(900_000);
    std::fs::write(&file, &data).unwrap();
    let out = within(
        "through two hops",
        s.exec(&format!("cat {}", file.display()), None),
    )
    .await
    .unwrap();
    assert_eq!(sha256(&out.stdout), sha256(&data));
    // Each hop's host key is checked under its own name.
    std::fs::write(&b.known_hosts, "").unwrap();
    let e = Session::connect(&route, &opts()).await.err().unwrap();
    assert!(
        format!("{e:#}").contains(&format!("[127.0.0.1]:{}", b.srv.port())),
        "{e:#}"
    );
    // Losing the first hop closes the whole session.
    a.srv.kill_connections();
    eventually("the session notices", async || s.is_closed()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_agent_signs() {
    let Some(r) = Rig::new("a_real_agent_signs", &["MaxAuthTries 3"]) else {
        return;
    };
    let mut paths = Vec::new();
    // More keys than the server allows tries. The right one is the identity file's, and last.
    for (i, k) in [
        KeyType::Rsa3072,
        KeyType::Ecdsa256,
        KeyType::Ed25519,
        KeyType::Ecdsa521,
        KeyType::Ed25519,
        KeyType::Rsa3072,
    ]
    .into_iter()
    .enumerate()
    {
        let p = r.dir.path().join(format!("a{i}"));
        openssh::keygen(&p, k, KeyFormat::OpenSsh, "").unwrap();
        paths.push(p);
    }
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let agent = SshAgent::start(&r.dir.path().join("ag"), &refs).unwrap();
    let right = &paths[5];
    std::fs::write(r.dir.path().join("s/authorized_keys"), public(right)).unwrap();
    // Only the public half is on disk, as when the private key lives in the agent or a token.
    let id = r.dir.path().join("only_pub");
    std::fs::write(r.dir.path().join("only_pub.pub"), public(right)).unwrap();
    let mut ep = r.endpoint();
    ep.identity_files = vec![id];
    let mut o = opts();
    o.agent = Agent::Path(agent.socket.clone());
    for only in [true, false] {
        ep.identities_only = only;
        let s = Session::connect(&Route::direct(ep.clone()), &o)
            .await
            .unwrap_or_else(|e| panic!("IdentitiesOnly {only}: {e:#}\n{}", r.srv.log()));
        assert_eq!(s.exec("echo ok", None).await.unwrap().stdout, b"ok\n");
    }
    // No identity file to go by: the server hangs up after three keys. Say what happened.
    ep.identities_only = false;
    ep.identity_files = vec![r.dir.path().join("none")];
    let e = Session::connect(&Route::direct(ep), &o)
        .await
        .err()
        .unwrap();
    assert!(
        matches!(e.downcast_ref(), Some(SshError::AuthFailed { .. })),
        "{e:#}"
    );
    assert!(format!("{e:#}").contains("too many keys"), "{e:#}");
}

/// With forwarding refused by the server, `-A` must not cost the user the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_agent_forwarding_is_survivable() {
    let Some(r) = Rig::new("refused_agent_forwarding_is_survivable", &[]) else {
        return;
    };
    let agent = SshAgent::start(&r.dir.path().join("ag"), &[&r.key]).unwrap();
    let mut o = opts();
    o.agent = Agent::Path(agent.socket.clone());
    o.forward_agent = true;
    let s = Session::connect(&r.route(), &o).await.unwrap();
    let e = within("agent link", s.agent_link(None)).await.unwrap_err();
    assert!(format!("{e:#}").contains("no forwarded agent"), "{e:#}");
    let mut ch = Term::new(s.open_pty("xterm", 80, 24).await.unwrap());
    ch.send("exec env PS1='re''ady> ' sh\r").await;
    ch.until("ready> ").await;
    ch.send("echo sock=[$SSH_AUTH_SOCK]\r").await;
    ch.until("sock=[]\r\n").await;
}

/// A connection nobody reads (a paused download) holds back itself only: OpenSSH gives each
/// channel its own window. The rest of the session, panes included, goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_forward_does_not_stall_the_session() {
    let Some(r) = Rig::new("a_stalled_forward_does_not_stall_the_session", &[]) else {
        return;
    };
    // A service that sends without end.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = sent.clone();
    let _source = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let count = count.clone();
            tokio::spawn(async move {
                let b = noise(64 * 1024);
                while let Ok(n) = s.write(&b).await {
                    count.fetch_add(n, Ordering::Relaxed);
                }
            });
        }
    });
    let d = Arc::new(Domain::new(r.route(), opts()));
    let spec = ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap();
    let lf = d.forward_local(&spec).await.unwrap();
    let mut stalled = tokio::net::TcpStream::connect(lf.addr).await.unwrap();
    let mut b = [0u8; 1024];
    stalled.read_exact(&mut b).await.unwrap();
    // Not read any further. The source stops once every buffer on the way is full.
    let mut last = 0;
    eventually("the source is held back", async || {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let now = sent.load(Ordering::Relaxed);
        std::mem::replace(&mut last, now) == now
    })
    .await;
    // sshd's and our window, and socket buffers: megabytes, not whatever the source had.
    assert!(last < 40 << 20, "{last} bytes buffered");
    let s = d.session().await.unwrap();
    let t = std::time::Instant::now();
    for i in 0..20 {
        let out = within(
            "exec beside a stalled forward",
            s.exec(&format!("echo {i}"), None),
        )
        .await
        .unwrap();
        assert_eq!(out.stdout, format!("{i}\n").into_bytes());
    }
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    // And it picks up again when its reader does.
    let mut more = vec![0u8; 8 << 20];
    within("the stalled one resumes", stalled.read_exact(&mut more))
        .await
        .unwrap();
}

/// The whole path: a remote process signs with a key that only the local throwaway agent has.
/// OpenSSH 10.1 and later put the forwarded socket in the real `~/.ssh/agent`, which tests may
/// not touch, so this runs on older servers only and says so otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_forwarding_reaches_the_local_agent() {
    let name = "agent_forwarding_reaches_the_local_agent";
    let Some(r) = Rig::new(name, &["AllowAgentForwarding yes"]) else {
        return;
    };
    if r.srv.version().agent_socket_in_home() {
        eprintln!(
            "SKIPPED {name}: {:?} creates forwarded agent sockets in the account's real ~/.ssh/agent",
            r.srv.version()
        );
        return;
    }
    let agent = SshAgent::start(&r.dir.path().join("ag"), &[&r.key]).unwrap();
    let mut o = opts();
    o.agent = Agent::Path(agent.socket.clone());
    o.forward_agent = true;
    let s = Session::connect(&r.route(), &o).await.unwrap();
    let home = r.dir.path().join("lbh");
    let link = s.agent_link(Some(&home.to_string_lossy())).await.unwrap();
    let out = s
        .exec(&format!("SSH_AUTH_SOCK={link} ssh-add -L"), None)
        .await
        .unwrap();
    let key = public(&r.key);
    let body = key.split_whitespace().nth(1).unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(body),
        "{out:?}"
    );
}

// ------------------------------------------------------------------ reconnects

/// sshd is killed (listener and sessions) and comes back on its port: the same Domain
/// connects again, and its forwards work again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnects_after_sshd_is_killed() {
    let Some(mut r) = Rig::new("reconnects_after_sshd_is_killed", &[]) else {
        return;
    };
    let d = Arc::new(Domain::new(r.route(), opts()));
    let (port, _echo) = echo_server().await;
    let l = d
        .forward_local(&ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap())
        .await
        .unwrap();
    let rp = d
        .add_remote_forward(&ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap())
        .await
        .unwrap();
    let _watch = d.watch(Duration::from_millis(100));
    assert!(echoes(l.addr.port(), b"one").await && echoes(rp, b"one").await);
    r.srv.kill();
    eventually("the drop is noticed", async || !d.is_live().await).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.srv.restart().unwrap();
    eventually("a new session", async || d.is_live().await).await;
    assert!(d.connects() >= 2);
    assert!(echoes(l.addr.port(), b"two").await);
    eventually("-R is back on its port", async || echoes(rp, b"two").await).await;
    // Only the connections die, the listener stays: the usual server-side drop.
    r.srv.kill_connections();
    eventually("connected a third time", async || {
        d.connects() >= 3 && d.is_live().await
    })
    .await;
    eventually("-R is back again", async || echoes(rp, b"three").await).await;
}

/// The network drops without the server noticing: its old session still holds the `-R` port
/// when we are back, so sshd refuses the forward until that session dies. It must come back
/// then, without another reconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_forward_returns_once_the_old_session_dies() {
    let Some(r) = Rig::new("a_remote_forward_returns_once_the_old_session_dies", &[]) else {
        return;
    };
    // A relay that can drop the client's side only.
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_port = relay.local_addr().unwrap().port();
    let upstream = r.srv.port();
    let (cut, cut_rx) = tokio::sync::watch::channel(0u32);
    let held = Arc::new(Mutex::new(Vec::new()));
    let keep = held.clone();
    let _relay = tokio::spawn(async move {
        while let Ok((mut c, _)) = relay.accept().await {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", upstream))
                .await
                .unwrap();
            let (mut rx, keep) = (cut_rx.clone(), keep.clone());
            rx.mark_unchanged();
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut c, &mut s) => {}
                    _ = rx.changed() => keep.lock().unwrap().push(s),
                }
            });
        }
    });
    let mut ep = r.endpoint();
    ep.port = relay_port;
    let line = std::fs::read_to_string(&r.known_hosts)
        .unwrap()
        .replace(&format!(":{upstream} "), &format!(":{relay_port} "));
    std::fs::write(&r.known_hosts, line).unwrap();
    let d = Arc::new(Domain::new(Route::direct(ep), opts()));
    let (port, _echo) = echo_server().await;
    let rp = d
        .add_remote_forward(&ForwardSpec::parse(&format!("0:127.0.0.1:{port}")).unwrap())
        .await
        .unwrap();
    let _watch = d.watch(Duration::from_millis(100));
    assert!(echoes(rp, b"one").await);
    cut.send(1).unwrap();
    eventually("reconnected", async || {
        d.connects() >= 2 && d.is_live().await
    })
    .await;
    // Still held by the first session on the server.
    assert!(
        r.srv.log().contains("Address already in use"),
        "{}",
        r.srv.log()
    );
    held.lock().unwrap().clear();
    eventually("-R is back", async || echoes(rp, b"two").await).await;
    assert_eq!(d.connects(), 2);
}

/// Bootstrap, the socket stream and reconnecting to it, over the real thing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_and_streams_through_sshd() {
    let Some(r) = Rig::new("bootstrap_and_streams_through_sshd", &[]) else {
        return;
    };
    let home = r.dir.path().join("lbh");
    let mut d = Domain::new(r.route(), opts());
    d.remote_home = Some(home.to_string_lossy().into_owned());
    d.search = crate::ssh::SEARCH_MINIMAL;
    let e = d.bootstrap().await.unwrap_err();
    assert!(
        matches!(e.downcast_ref(), Some(SshError::ServerMissing { .. })),
        "{e:#}"
    );
    // A stand-in server: live pid (ours) and a socket that echoes.
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("server.json"),
        format!("{{ \"pid\": {} }}\n", std::process::id()),
    )
    .unwrap();
    let l = tokio::net::UnixListener::bind(home.join("ladybird.sock")).unwrap();
    let _fake = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    // More streams than sshd's MaxSessions (10): they are not sessions, so all must work.
    let mut streams = Vec::new();
    for i in 0..15u8 {
        let mut s = d.open_unix().await.unwrap();
        s.write_all(&[i; 5]).await.unwrap();
        streams.push(s);
    }
    for (i, s) in streams.iter_mut().enumerate() {
        let mut b = [0u8; 5];
        within("echo", s.read_exact(&mut b)).await.unwrap();
        assert_eq!(b, [i as u8; 5]);
    }
    assert_eq!(d.connects(), 1);
    r.srv.kill_connections();
    let mut b = [0u8; 1];
    let end = within("the stream ends", streams[0].read(&mut b)).await;
    assert!(matches!(end, Ok(0) | Err(_)), "{end:?}");
    let mut s = d.open_unix().await.unwrap();
    s.write_all(b"again").await.unwrap();
    let mut b = [0u8; 5];
    within("echo after reconnect", s.read_exact(&mut b))
        .await
        .unwrap();
    assert_eq!(&b, b"again");
    assert_eq!(d.connects(), 2);
}
