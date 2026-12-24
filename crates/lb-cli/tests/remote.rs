//! End-to-end integration tests for remote access in `lb` against real TLS `ladybirdd` servers.
#![cfg(unix)]

use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

const LB_TIMEOUT: Duration = Duration::from_secs(30);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let id = N.fetch_add(1, Ordering::Relaxed);
        // Short path under /tmp so Unix sockets stay well under macOS's 104-byte limit.
        let p = PathBuf::from(format!("/tmp/lbr-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        ChildGuard(Some(child))
    }

    fn inner_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child already stopped")
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lb_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_lb"))
}

fn ladybirdd_bin() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let bin = lb_bin().with_file_name("ladybirdd");
        if !bin.is_file() {
            let status = Command::new("nice")
                .args([
                    "-n",
                    "15",
                    env!("CARGO"),
                    "build",
                    "-p",
                    "lb_server",
                    "--bin",
                    "ladybirdd",
                ])
                .env("CARGO_BUILD_JOBS", "4")
                .env("LADYBIRD_NO_OSASCRIPT", "1")
                .status()
                .expect("building ladybirdd");
            assert!(status.success(), "cargo build ladybirdd failed: {status}");
        }
        bin
    })
}

fn base_lb_cmd(client_home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(lb_bin());
    cmd.args(args)
        .env("LADYBIRD_HOME", client_home)
        .env("LADYBIRD_NO_AUTOSTART", "1")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env("NO_COLOR", "1")
        .env_remove("LADYBIRD_SERVER")
        .env_remove("LADYBIRD_TOKEN")
        .env_remove("LADYBIRD_FINGERPRINT")
        .env_remove("LADYBIRD_PANE");
    cmd
}

fn drain_to_vec<R: Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        buf
    })
}

fn run_lb(client_home: &Path, args: &[&str]) -> Output {
    let mut child = base_lb_cmd(client_home, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawning lb {args:?}: {e}"));

    let out_t = drain_to_vec(child.stdout.take().unwrap());
    let err_t = drain_to_vec(child.stderr.take().unwrap());

    let deadline = Instant::now() + LB_TIMEOUT;
    let status: ExitStatus = loop {
        match child.try_wait().expect("waiting on lb") {
            Some(s) => break s,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let out = out_t.join().unwrap_or_default();
                let err = err_t.join().unwrap_or_default();
                panic!(
                    "lb {args:?} timed out after {LB_TIMEOUT:?}\nstdout: {}\nstderr: {}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err),
                );
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };

    Output {
        status,
        stdout: out_t.join().unwrap_or_default(),
        stderr: err_t.join().unwrap_or_default(),
    }
}

fn stdout_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr_str(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[derive(Clone, Debug)]
struct ServerInfo {
    port: u16,
    token: String,
    fingerprint: String,
}

struct TlsServer {
    child: Option<Child>,
    home: PathBuf,
    user: PathBuf,
    log: PathBuf,
    info: ServerInfo,
}

impl TlsServer {
    fn start(base: &Path, sub: &str, port: u16) -> Self {
        let home = base.join(sub);
        let user = base.join(format!("{sub}u"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        let log = home.join("server.log");
        let mut srv = TlsServer {
            child: None,
            home,
            user,
            log,
            info: ServerInfo {
                port: 0,
                token: String::new(),
                fingerprint: String::new(),
            },
        };
        srv.start_with_port(port);
        srv
    }

    fn start_with_port(&mut self, port: u16) {
        assert!(self.child.is_none(), "server already running");
        let sf_path = self.home.join("server.json");
        let _ = std::fs::remove_file(&sf_path);

        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .unwrap();
        let log_err = log_file.try_clone().unwrap();

        let child = Command::new(ladybirdd_bin())
            .args(["--home"])
            .arg(&self.home)
            .args(["--port", &port.to_string(), "--tls", "--no-restore"])
            .env("HOME", &self.user)
            .env("SHELL", "/bin/sh")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env_remove("LADYBIRD_HOME")
            .env_remove("LADYBIRD_SERVER")
            .env_remove("LADYBIRD_TOKEN")
            .env_remove("LADYBIRD_FINGERPRINT")
            .env_remove("LADYBIRD_PANE")
            .stdin(Stdio::null())
            .stdout(log_file)
            .stderr(log_err)
            .spawn()
            .expect("spawning ladybirdd");
        self.child = Some(child);

        let deadline = Instant::now() + Duration::from_secs(10);
        let parsed: Value = loop {
            if let Some(c) = self.child.as_mut()
                && let Ok(Some(status)) = c.try_wait()
            {
                let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                panic!("ladybirdd exited early ({status}) on port {port}:\n{log}");
            }
            if let Ok(bytes) = std::fs::read(&sf_path)
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && v["port"].as_u64().is_some_and(|p| p > 0)
            {
                break v;
            }
            if Instant::now() >= deadline {
                let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                panic!("timed out waiting for server.json at {:?}:\n{log}", sf_path);
            }
            std::thread::sleep(Duration::from_millis(15));
        };

        let port_u16 = parsed["port"].as_u64().expect("port") as u16;
        let token = parsed["token"].as_str().expect("token").to_string();
        assert_eq!(parsed["tls"].as_bool(), Some(true), "expected tls: true");
        let fingerprint = parsed["fingerprint"]
            .as_str()
            .expect("fingerprint")
            .to_string();

        // Wait until TCP listener accepts connections.
        let addr = format!("127.0.0.1:{port_u16}");
        while TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_millis(100))
            .is_err()
        {
            if Instant::now() >= deadline {
                let log = std::fs::read_to_string(&self.log).unwrap_or_default();
                panic!("timed out waiting for TCP {addr}:\n{log}");
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        self.info = ServerInfo {
            port: port_u16,
            token,
            fingerprint,
        };
    }

    fn wss_url(&self) -> String {
        format!("wss://127.0.0.1:{}", self.info.port)
    }

    fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}", self.info.port)
    }

    fn host_port(&self) -> String {
        format!("127.0.0.1:{}", self.info.port)
    }

    fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let mut stop_cmd = Command::new(lb_bin());
        stop_cmd
            .args(["--home"])
            .arg(&self.home)
            .args(["server", "stop"])
            .env("LADYBIRD_HOME", &self.home)
            .env("LADYBIRD_NO_AUTOSTART", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut stopper) = stop_cmd.spawn() {
            let stop_deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match stopper.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < stop_deadline => {
                        std::thread::sleep(Duration::from_millis(15));
                    }
                    _ => {
                        let _ = stopper.kill();
                        let _ = stopper.wait();
                        break;
                    }
                }
            }
        }

        let wait_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                _ if Instant::now() >= wait_deadline => break,
                _ => std::thread::sleep(Duration::from_millis(15)),
            }
        }

        if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let term_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                _ if Instant::now() >= term_deadline => break,
                _ => std::thread::sleep(Duration::from_millis(15)),
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for TlsServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn xorshift_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = if seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        seed
    };
    let mut out = vec![0u8; len];
    let mut i = 0;
    while i < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        let take = (len - i).min(8);
        out[i..i + take].copy_from_slice(&bytes[..take]);
        i += take;
    }
    out
}

fn read_known(client_home: &Path) -> Value {
    let path = client_home.join("known_servers.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("reading {path:?}: {e}"));
    serde_json::from_slice(&bytes).expect("known_servers.json must be valid JSON")
}

#[test]
fn tls_pin_first_use() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let srv_b = TlsServer::start(tmp.path(), "b", 0);
    assert_ne!(srv_a.info.fingerprint, srv_b.info.fingerprint);

    let url_a = srv_a.wss_url();
    let url_b = srv_b.wss_url();

    // First use against A pins its certificate.
    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "--json",
            "ls",
        ],
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );
    assert!(
        stderr_str(&o).contains("pinned"),
        "first use stderr should mention 'pinned': {}",
        stderr_str(&o)
    );

    let known_path = client.join("known_servers.json");
    let mode = std::fs::metadata(&known_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "known_servers.json must have mode 0600");

    let known = read_known(&client);
    assert_eq!(
        known["servers"][srv_a.host_port()]["fingerprint"].as_str(),
        Some(srv_a.info.fingerprint.as_str())
    );

    // Second call against A succeeds without the "pinned" message.
    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "--json",
            "ls",
        ],
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );
    assert!(
        !stderr_str(&o).contains("pinned"),
        "repeat call should not re-pin: {}",
        stderr_str(&o)
    );

    // First use against B pins B alongside A.
    let o = run_lb(
        &client,
        &[
            "--server",
            &url_b,
            "--token",
            &srv_b.info.token,
            "--json",
            "ls",
        ],
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );
    assert!(
        stderr_str(&o).contains("pinned"),
        "first use against B stderr should mention 'pinned': {}",
        stderr_str(&o)
    );

    let known = read_known(&client);
    assert_eq!(
        known["servers"][srv_a.host_port()]["fingerprint"].as_str(),
        Some(srv_a.info.fingerprint.as_str())
    );
    assert_eq!(
        known["servers"][srv_b.host_port()]["fingerprint"].as_str(),
        Some(srv_b.info.fingerprint.as_str())
    );
}

#[test]
fn tls_mismatch_refused() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let mut srv_a = TlsServer::start(tmp.path(), "a", 0);
    let port_a = srv_a.info.port;
    let fp_old = srv_a.info.fingerprint.clone();
    let url_a = srv_a.wss_url();
    let hp_a = srv_a.host_port();

    // Pin A first.
    let o = run_lb(
        &client,
        &["--server", &url_a, "--token", &srv_a.info.token, "ls"],
    );
    assert!(o.status.success(), "stderr={}", stderr_str(&o));

    // Stop A, wipe its TLS identity, and restart on the exact same port.
    srv_a.stop();
    std::fs::remove_dir_all(srv_a.home.join("tls")).unwrap();
    srv_a.start_with_port(port_a);
    let fp_new = srv_a.info.fingerprint.clone();
    assert_ne!(
        fp_old, fp_new,
        "regenerated cert must have a new fingerprint"
    );

    // Client must refuse the changed certificate and show both fingerprints.
    let o = run_lb(
        &client,
        &["--server", &url_a, "--token", &srv_a.info.token, "ls"],
    );
    assert!(!o.status.success(), "mismatch must fail");
    let err = stderr_str(&o);
    assert!(err.contains("does NOT match"), "stderr={err}");
    assert!(err.contains(&fp_old), "missing old fp {fp_old} in: {err}");
    assert!(err.contains(&fp_new), "missing new fp {fp_new} in: {err}");
    // Existing pin must remain intact after refusal.
    let known = read_known(&client);
    assert_eq!(
        known["servers"][&hp_a]["fingerprint"].as_str(),
        Some(fp_old.as_str())
    );

    // Forgetting the pin lets the next connect re-pin to the new cert.
    let o = run_lb(&client, &["known", "forget", &hp_a]);
    assert!(o.status.success(), "stderr={}", stderr_str(&o));

    let o = run_lb(
        &client,
        &["--server", &url_a, "--token", &srv_a.info.token, "ls"],
    );
    assert!(
        o.status.success(),
        "re-pin after forget should succeed; stderr={}",
        stderr_str(&o)
    );
    assert!(
        stderr_str(&o).contains("pinned"),
        "expected pinned notice after forget; stderr={}",
        stderr_str(&o)
    );
    let known = read_known(&client);
    assert_eq!(
        known["servers"][&hp_a]["fingerprint"].as_str(),
        Some(fp_new.as_str())
    );
}

#[test]
fn explicit_fingerprint() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let url_a = srv_a.wss_url();
    let wrong_fp = format!("sha256:{}", "0".repeat(64));

    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "--fingerprint",
            &wrong_fp,
            "ls",
        ],
    );
    assert!(!o.status.success(), "wrong fingerprint must fail");
    let err = stderr_str(&o);
    assert!(err.contains("does NOT match"), "stderr={err}");
    assert!(
        !client.join("known_servers.json").exists(),
        "failed explicit fingerprint must not write known_servers.json"
    );

    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "--fingerprint",
            &srv_a.info.fingerprint,
            "ls",
        ],
    );
    assert!(
        o.status.success(),
        "right fingerprint must succeed; stderr={}",
        stderr_str(&o)
    );
    let known = read_known(&client);
    assert_eq!(
        known["servers"][srv_a.host_port()]["fingerprint"].as_str(),
        Some(srv_a.info.fingerprint.as_str())
    );
}

/// The printed address works for a server that listens on loopback only (its `.local` name would
/// lead to an address nothing listens on), and the note says who can use it.
#[test]
fn share_link_of_a_tls_server_on_loopback() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv = TlsServer::start(tmp.path(), "a", 0);
    let create = ["share", "create", "--read-only", "--web"];
    let o = run_lb(&srv.home, &[&["--json"], &create[..]].concat());
    assert!(o.status.success(), "stderr={}", stderr_str(&o));
    let v: Value = serde_json::from_str(&stdout_str(&o)).unwrap();
    let (url, token) = (v["url"].as_str().unwrap(), v["token"].as_str().unwrap());
    assert_eq!(url, srv.wss_url());
    assert_eq!(
        v["web_url"],
        format!("https://{}/app/#token={token}", srv.host_port()).as_str()
    );
    let o = run_lb(
        &client,
        &[
            "--server",
            url,
            "--fingerprint",
            v["fingerprint"].as_str().unwrap(),
            "--token",
            token,
            "ls",
        ],
    );
    assert!(o.status.success(), "stderr={}", stderr_str(&o));
    let o = run_lb(&srv.home, &create);
    let out = stdout_str(&o);
    assert!(out.contains("only listens on loopback;"), "{out}");
}

#[test]
fn connect_registers() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_b = TlsServer::start(tmp.path(), "b", 0);
    let url_b = srv_b.wss_url();

    let o = run_lb(
        &client,
        &[
            "connect",
            &url_b,
            "--token",
            &srv_b.info.token,
            "--name",
            "bee",
        ],
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );

    let o = run_lb(&client, &["servers", "--json"]);
    assert!(o.status.success(), "stderr={}", stderr_str(&o));
    let out = stdout_str(&o);
    assert!(
        !out.contains(&srv_b.info.token),
        "lb servers --json must not expose the token: {out}"
    );
    let v: Value = serde_json::from_str(&out).expect("servers json");
    let entries = v["servers"].as_array().expect("servers array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["name"].as_str(), Some("bee"));
    assert_eq!(entries[0]["transport"].as_str(), Some("ws"));
    assert_eq!(entries[0]["has_token"].as_bool(), Some(true));

    // Works by name without passing --token.
    let o = run_lb(&client, &["--server", "bee", "ls", "--json"]);
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );
    let ls: Value = serde_json::from_slice(&o.stdout).expect("ls json");
    assert!(ls["sessions"].is_array(), "{ls}");

    let o = run_lb(&client, &["disconnect", "bee"]);
    assert!(o.status.success(), "stderr={}", stderr_str(&o));

    let o = run_lb(&client, &["servers", "--json"]);
    assert!(o.status.success(), "stderr={}", stderr_str(&o));
    let v: Value = serde_json::from_slice(&o.stdout).expect("servers json");
    assert_eq!(v["servers"].as_array().unwrap().len(), 0);
}

#[test]
fn plain_ws_policy() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let ws_a = srv_a.ws_url();

    // Server sniffs the first byte and allows plain ws:// on loopback.
    let o = run_lb(
        &client,
        &["--server", &ws_a, "--token", &srv_a.info.token, "ls"],
    );
    assert!(
        o.status.success(),
        "loopback plain ws:// should succeed; stderr={}",
        stderr_str(&o)
    );

    // Non-loopback plain ws:// with a token must fail immediately with no network call.
    let start = Instant::now();
    let o = run_lb(
        &client,
        &["--server", "ws://192.0.2.1:7711", "--token", "x", "ls"],
    );
    let elapsed = start.elapsed();
    assert!(!o.status.success(), "non-loopback plain ws:// must fail");
    assert!(
        stderr_str(&o).contains("clear text"),
        "stderr={}",
        stderr_str(&o)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "token policy check must fail fast (took {elapsed:?})"
    );
}

#[test]
fn chunked_upload_over_tls() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let url_a = srv_a.wss_url();

    let payload = xorshift_bytes(0xdead_beef_cafe_babe, 20 * 1024 * 1024);
    let file_path = tmp.path().join("payload.bin");
    std::fs::write(&file_path, &payload).unwrap();

    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "upload",
            file_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout_str(&o),
        stderr_str(&o)
    );

    let res: Value = serde_json::from_slice(&o.stdout).expect("upload json");
    let uploaded_path = PathBuf::from(res["path"].as_str().expect("upload path"));
    assert!(
        uploaded_path.is_file(),
        "uploaded file missing: {uploaded_path:?}"
    );
    let canon_uploads = std::fs::canonicalize(srv_a.home.join("uploads")).unwrap();
    let canon_file = std::fs::canonicalize(&uploaded_path).unwrap();
    assert!(
        canon_file.starts_with(&canon_uploads),
        "uploaded file {canon_file:?} is not under {canon_uploads:?}"
    );

    let got = std::fs::read(&uploaded_path).unwrap();
    assert_eq!(got.len(), payload.len(), "uploaded size mismatch");
    assert_eq!(got, payload, "uploaded bytes differ");
}

#[test]
fn forward_round_trip() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();

    let help = run_lb(&client, &["forward", "--help"]);
    assert!(
        help.status.success(),
        "lb forward --help failed: {}",
        stderr_str(&help)
    );

    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let url_a = srv_a.wss_url();

    // Start a loopback TCP echo server representing a remote dev server.
    let echo_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let echo_port = echo_listener.local_addr().unwrap().port();
    echo_listener.set_nonblocking(true).unwrap();
    let stop_echo = Arc::new(AtomicBool::new(false));
    let stop_echo_bg = stop_echo.clone();
    let echo_thread = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_echo_bg.load(Ordering::Relaxed) {
            match echo_listener.accept() {
                Ok((mut s, _)) => {
                    s.set_nonblocking(false).ok();
                    s.set_nodelay(true).ok();
                    workers.push(std::thread::spawn(move || {
                        let mut buf = [0u8; 64 * 1024];
                        loop {
                            match s.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    if s.write_all(&buf[..n]).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let echo_port_s = echo_port.to_string();
    let mut fwd = ChildGuard::new(
        base_lb_cmd(
            &client,
            &[
                "--server",
                &url_a,
                "--token",
                &srv_a.info.token,
                "forward",
                &echo_port_s,
                "--local-port",
                "0",
                "--json",
            ],
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawning lb forward"),
    );

    let fwd_stdout = fwd.inner_mut().stdout.take().unwrap();
    let fwd_stderr = fwd.inner_mut().stderr.take().unwrap();
    let err_t = drain_to_vec(fwd_stderr);
    let (line_tx, line_rx) = mpsc::channel();
    let _out_reader = std::thread::spawn(move || {
        let mut r = BufReader::new(fwd_stdout);
        let mut line = String::new();
        if r.read_line(&mut line).is_ok() && !line.is_empty() {
            let _ = line_tx.send(line);
        }
    });

    let first_line = match line_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(line) => line,
        Err(_) => {
            fwd.stop();
            let err = err_t.join().unwrap_or_default();
            panic!(
                "lb forward did not print banner JSON line; stderr={}",
                String::from_utf8_lossy(&err)
            );
        }
    };
    let banner: Value = serde_json::from_str(first_line.trim()).expect("forward banner JSON");
    let local_addr = banner["local"].as_str().expect("banner local").to_string();

    // 4 concurrent clients, each sending and reading back 2 MiB intact.
    let size = 2 * 1024 * 1024;
    let clients: Vec<_> = (0u64..4)
        .map(|i| {
            let addr = local_addr.clone();
            std::thread::spawn(move || {
                let expected = xorshift_bytes(0x1000_0001 + i * 0x1234_5678, size);
                let mut stream = TcpStream::connect(&addr)
                    .unwrap_or_else(|e| panic!("client {i} connect {addr}: {e}"));
                stream.set_nodelay(true).ok();
                stream
                    .set_read_timeout(Some(Duration::from_secs(20)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(20)))
                    .unwrap();

                let mut writer_stream = stream.try_clone().unwrap();
                let to_send = expected.clone();
                let writer = std::thread::spawn(move || {
                    for chunk in to_send.chunks(64 * 1024) {
                        writer_stream.write_all(chunk).unwrap();
                    }
                    let _ = writer_stream.shutdown(Shutdown::Write);
                });

                let mut got = Vec::with_capacity(size);
                stream.read_to_end(&mut got).unwrap();
                writer.join().unwrap();

                assert_eq!(got.len(), expected.len(), "client {i} size mismatch");
                assert_eq!(got, expected, "client {i} echoed bytes differ");
            })
        })
        .collect();

    for c in clients {
        c.join().expect("client thread panicked");
    }

    fwd.stop();
    stop_echo.store(true, Ordering::Relaxed);
    let _ = echo_thread.join();
    let _ = err_t.join();
}

fn spawn_events(client_home: &Path, url: &str, token: &str) -> (ChildGuard, mpsc::Receiver<Value>) {
    let mut child = ChildGuard::new(
        base_lb_cmd(
            client_home,
            &[
                "--server",
                url,
                "--token",
                token,
                "events",
                "--kind",
                "clipboard",
            ],
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawning lb events"),
    );

    let stdout = child.inner_mut().stdout.take().unwrap();
    let stderr = child.inner_mut().stderr.take().unwrap();
    let _err_t = drain_to_vec(stderr);
    let (tx, rx) = mpsc::channel();
    let _reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    (child, rx)
}

fn wait_for_clipboard(rx: &mpsc::Receiver<Value>, want: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return false;
        }
        match rx.recv_timeout(rem) {
            Ok(v) if v["event"].as_str() == Some("clipboard") && v["data"]["text"] == want => {
                return true;
            }
            Ok(_) => continue,
            Err(_) => return false,
        }
    }
}

fn ensure_subscribed(
    client_home: &Path,
    url: &str,
    token: &str,
    rx: &mpsc::Receiver<Value>,
    probe: &str,
) {
    let params = format!(r#"{{"text":"{probe}"}}"#);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let o = run_lb(
            client_home,
            &[
                "--server",
                url,
                "--token",
                token,
                "call",
                "clipboard.set",
                &params,
            ],
        );
        assert!(o.status.success(), "probe stderr={}", stderr_str(&o));
        if wait_for_clipboard(rx, probe, Duration::from_millis(250)) {
            return;
        }
    }
    panic!("events subscriber for {url} did not receive probe {probe:?} in time");
}

#[test]
fn two_servers_clipboard() {
    let tmp = TempDir::new();
    let client = tmp.path().join("c");
    std::fs::create_dir_all(&client).unwrap();
    let srv_a = TlsServer::start(tmp.path(), "a", 0);
    let srv_b = TlsServer::start(tmp.path(), "b", 0);
    let url_a = srv_a.wss_url();
    let url_b = srv_b.wss_url();

    // Pre-pin sequentially so concurrent first-use clients don't race writing known_servers.json.
    for s in [&srv_a, &srv_b] {
        let u = s.wss_url();
        let o = run_lb(&client, &["--server", &u, "--token", &s.info.token, "ls"]);
        assert!(o.status.success(), "stderr={}", stderr_str(&o));
    }

    let (mut sub_a, rx_a) = spawn_events(&client, &url_a, &srv_a.info.token);
    let (mut sub_b, rx_b) = spawn_events(&client, &url_b, &srv_b.info.token);

    ensure_subscribed(&client, &url_a, &srv_a.info.token, &rx_a, "probe-a");
    ensure_subscribed(&client, &url_b, &srv_b.info.token, &rx_b, "probe-b");

    let o = run_lb(
        &client,
        &[
            "--server",
            &url_a,
            "--token",
            &srv_a.info.token,
            "call",
            "clipboard.set",
            r#"{"text":"hello from A"}"#,
        ],
    );
    assert!(o.status.success(), "stderr={}", stderr_str(&o));

    assert!(
        wait_for_clipboard(&rx_a, "hello from A", Duration::from_secs(5)),
        "expected clipboard event on A's subscriber"
    );
    assert!(
        !wait_for_clipboard(&rx_b, "hello from A", Duration::from_millis(500)),
        "clipboard event from A must NOT appear on B's subscriber"
    );

    sub_a.stop();
    sub_b.stop();
}

/// A server that cannot start says why at once, not "did not come up" after a timeout.
#[test]
fn a_server_that_cannot_start_says_why() {
    ladybirdd_bin();
    let d = TempDir::new();
    // The lock file cannot be opened: a directory has its name.
    std::fs::create_dir_all(d.path().join("ladybirdd.lock")).unwrap();
    std::fs::write(d.path().join("server.log"), "an old line\n").unwrap();
    let t = Instant::now();
    let o = Command::new(lb_bin())
        .arg("ls")
        .env("LADYBIRD_HOME", d.path())
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env_remove("LADYBIRD_NO_AUTOSTART")
        .env_remove("LADYBIRD_SERVER")
        .output()
        .unwrap();
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success());
    assert!(
        e.contains("ladybirdd stopped right away") && e.contains("cannot write in"),
        "{e}"
    );
    assert!(!e.contains("an old line"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// A started server leaves nothing in the home that others can read, and the browser link keeps
/// the owner token out of the request line (proxies and logs see that).
#[test]
fn a_started_server_keeps_its_token_and_files_private() {
    /// Stops the server that `lb` started, also when an assertion fails.
    struct Stop<'a>(&'a Path);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = Command::new(lb_bin())
                .args(["kill-server", "--force"])
                .env("LADYBIRD_HOME", self.0)
                .env("HOME", self.0)
                .output();
        }
    }
    let home = TempDir::new();
    let _stop = Stop(home.path());
    ladybirdd_bin();
    let lb = |args: &[&str]| {
        let o = Command::new(lb_bin())
            .args(args)
            .env("LADYBIRD_HOME", home.path())
            .env("HOME", home.path())
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}: {o:?}");
        String::from_utf8(o.stdout).unwrap()
    };
    let link = lb(&["open", "--browser"]);
    let mut open = Vec::new();
    for e in std::fs::read_dir(home.path()).unwrap() {
        let e = e.unwrap();
        // Files are replaced by renaming a temporary one, which may be gone again.
        let Ok(m) = e.metadata() else { continue };
        if m.is_file() && m.permissions().mode() & 0o077 != 0 {
            open.push(e.file_name());
        }
    }
    let file: Value =
        serde_json::from_slice(&std::fs::read(home.path().join("server.json")).unwrap()).unwrap();
    lb(&["kill-server"]);
    assert_eq!(
        link.trim(),
        format!(
            "http://127.0.0.1:{}/app/#token={}",
            file["port"],
            file["token"].as_str().unwrap()
        )
    );
    assert!(open.is_empty(), "others can read {open:?}");
}
