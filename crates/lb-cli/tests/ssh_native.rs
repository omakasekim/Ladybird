//! `lb ssh` and native `lb connect ssh` end to end, over loopback only: an in-process russh
//! server (lb_remote::testing, keys generated per run) in front of a real ladybirdd in a temp home.
#![cfg(unix)]

mod common;

use common::Server;
use lb_common::testdir;
use lb_remote::testing::{ServerConfig, TestServer, random_key, write_key};
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

struct Rig {
    remote: Server,
    ssh: TestServer,
    user: PathBuf,
    local: PathBuf,
    _rt: tokio::runtime::Runtime,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.remote.stop();
        testdir::remove(&self.user);
    }
}

fn rig(name: &str, trust: bool) -> Rig {
    static N: AtomicU32 = AtomicU32::new(0);
    let remote = Server::start(name);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let user = testdir::short_root().join(format!(
        "lbs-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(user.join(".ssh")).unwrap();
    let key = random_key();
    write_key(&key, &user.join(".ssh/id_ed25519")).unwrap();
    let ssh = rt.block_on(TestServer::start(ServerConfig {
        user: "tester".into(),
        authorized: vec![key.public_key().clone()],
        home: remote.user.clone(),
    }));
    if trust {
        std::fs::write(
            user.join(".ssh/known_hosts"),
            ssh.known_hosts_line("127.0.0.1"),
        )
        .unwrap();
    }
    let local = user.join("lbh");
    Rig {
        remote,
        ssh,
        local,
        user,
        _rt: rt,
    }
}

impl Rig {
    fn lb(&self, args: &[&str], stdin: Option<&[u8]>) -> Output {
        let mut c = self.cmd(args);
        match stdin {
            None => {
                c.stdin(Stdio::null());
                c.output().unwrap()
            }
            Some(data) => {
                use std::io::Write;
                c.stdin(Stdio::piped());
                let mut child = c.spawn().unwrap();
                let mut si = child.stdin.take().unwrap();
                si.write_all(data).unwrap();
                // Keep stdin open until the remote shell exits on its own ("exit").
                let out = child.wait_with_output().unwrap();
                drop(si);
                out
            }
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_lb"));
        c.arg("--home")
            .arg(&self.local)
            .args(args)
            .env("HOME", &self.user)
            .env("LB_SSH_NO_TTY", "1")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("NO_COLOR", "1")
            .env("TERM", "xterm-256color")
            .env_remove("SSH_AUTH_SOCK")
            .env_remove("LADYBIRD_SSH")
            .env_remove("LADYBIRD_SSH_CONFIG")
            .env_remove("LADYBIRD_SERVER")
            .env_remove("LADYBIRD_PANE")
            .env_remove("LADYBIRD_HOME")
            .current_dir(&self.user)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn port(&self) -> String {
        self.ssh.port().to_string()
    }

    fn remote_home(&self) -> &str {
        self.remote.home.to_str().unwrap()
    }
}

fn json_of(o: &Output) -> Value {
    assert!(
        o.status.success(),
        "lb failed: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let s = String::from_utf8_lossy(&o.stdout);
    serde_json::from_str(s.lines().last().unwrap_or("null")).unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn ssh_opens_a_pane_on_the_remote_server() {
    let r = rig("sshpane", true);
    let port = r.port();
    let o = r.lb(
        &[
            "--json",
            "ssh",
            "-p",
            &port,
            "-l",
            "tester",
            "127.0.0.1",
            "--remote-home",
            r.remote_home(),
            "--no-agent",
            "--",
            "sh",
            "-c",
            "echo native-ok; sleep 60",
        ],
        None,
    );
    let v = json_of(&o);
    let pane = v["pane"].as_str().unwrap().to_string();
    assert_eq!(v["server"], "127.0.0.1");
    r.remote.until(20, "pane output on the remote server", || {
        r.remote.capture(&pane).contains("native-ok").then_some(())
    });
    // Registered as a native entry; later commands open their own session.
    let reg: Value =
        serde_json::from_str(&std::fs::read_to_string(r.local.join("servers.json")).unwrap())
            .unwrap();
    let e = &reg["servers"][0];
    assert_eq!(e["transport"], "ssh");
    assert_eq!(e["ssh"]["native"], true);
    assert_eq!(
        e["ssh"]["remote_socket"],
        format!("{}/ladybird.sock", r.remote_home())
    );
    let ls = json_of(&r.lb(&["--json", "--server", "127.0.0.1", "ls"], None));
    assert!(ls["panes"].get(&pane).is_some(), "{ls}");
    let servers = json_of(&r.lb(&["--json", "servers"], None));
    assert_eq!(servers["servers"][0]["up"], Value::Null);
    // Two logins: lb ssh and lb ls (lb servers only reads the file).
    assert_eq!(r.ssh.logins.load(Ordering::Relaxed), 2);
}

#[test]
fn connect_ssh_is_native() {
    let r = rig("sshconn", true);
    let port = r.port();
    let target = "tester@127.0.0.1";
    let o = r.lb(
        &[
            "--json",
            "connect",
            "ssh",
            target,
            "--port",
            &port,
            "--remote-home",
            r.remote_home(),
            "--name",
            "box",
        ],
        None,
    );
    let v = json_of(&o);
    assert_eq!(v["native"], true);
    assert_eq!(v["name"], "box");
    assert!(v["server"]["version"].is_string());
    // -o is an OpenSSH option.
    let o = r.lb(&["connect", "ssh", target, "-o", "A=b"], None);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("--openssh"), "{}", stderr(&o));
    let o = r.lb(&["--server", "box", "ls"], None);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = r.lb(&["--json", "disconnect", "box", "--forget"], None);
    assert!(o.status.success(), "{}", stderr(&o));
}

#[test]
fn unknown_host_key_is_refused_without_a_terminal() {
    let r = rig("sshunk", false);
    let port = r.port();
    let o = r.lb(
        &[
            "ssh",
            "-p",
            &port,
            "-l",
            "tester",
            "127.0.0.1",
            "--remote-home",
            r.remote_home(),
        ],
        None,
    );
    assert!(!o.status.success());
    let e = stderr(&o);
    assert!(
        e.contains("unknown host key") && e.contains("SHA256:"),
        "{e}"
    );
    assert!(!r.user.join(".ssh/known_hosts").exists());
    assert_eq!(r.ssh.logins.load(Ordering::Relaxed), 0);
}

#[test]
fn changed_host_key_is_refused() {
    let r = rig("sshchg", false);
    let other = random_key();
    let b = lb_remote::testing::blob(other.public_key());
    use base64::Engine as _;
    std::fs::write(
        r.user.join(".ssh/known_hosts"),
        format!(
            "[127.0.0.1]:{} ssh-ed25519 {}\n",
            r.port(),
            base64::engine::general_purpose::STANDARD.encode(b)
        ),
    )
    .unwrap();
    let port = r.port();
    let o = r.lb(
        &["ssh", "-p", &port, "-l", "tester", "127.0.0.1", "--plain"],
        None,
    );
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("REMOTE HOST KEY CHANGED"),
        "{}",
        stderr(&o)
    );
    assert_eq!(r.ssh.logins.load(Ordering::Relaxed), 0);
}

#[test]
fn plain_mode_is_a_remote_pty_without_a_server() {
    let r = rig("sshplain", true);
    let port = r.port();
    let o = r.lb(
        &["ssh", "--plain", "-p", &port, "-l", "tester", "127.0.0.1"],
        Some(b"hello\rexit\r"),
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}{}", stderr(&o));
    assert!(out.contains("fake-shell term=xterm-256color"), "{out}");
    assert!(out.contains("echo:hello"), "{out}");
    let e = stderr(&o);
    assert!(
        e.contains("plain SSH shell") && e.contains("ends if the connection drops"),
        "{e}"
    );
    assert_eq!(r.ssh.ptys.lock().unwrap().len(), 1);
    // Nothing registered, nothing exec'd on the remote side.
    assert!(!r.local.join("servers.json").exists());
    assert!(r.ssh.execs.lock().unwrap().is_empty());
}

/// A loopback TCP echo server on a thread (the service the forwards reach).
fn echo_server() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            std::thread::spawn(move || {
                use std::io::{Read, Write};
                let mut b = [0u8; 512];
                while let Ok(n) = s.read(&mut b) {
                    if n == 0 || s.write_all(&[b"echo:", &b[..n]].concat()).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

fn echo_through(port: u16, msg: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    c.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .ok()?;
    c.write_all(msg).ok()?;
    let mut got = Vec::new();
    let mut b = [0u8; 256];
    while got.len() < msg.len() + 5 {
        let n = common::read_on(&mut c, &mut b).ok()?;
        if n == 0 {
            return None;
        }
        got.extend_from_slice(&b[..n]);
    }
    Some(got)
}

/// Kills the child on drop (a failed assert must not leave `lb ssh -N` running).
struct Kill(std::process::Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn forwards_only_and_back_after_a_drop() {
    let r = rig("sshfwd", true);
    let echo = echo_server();
    let port = r.port();
    let lspec = format!("0:127.0.0.1:{echo}");
    let rspec = format!("0:127.0.0.1:{echo}");
    let mut c = r.cmd(&[
        "ssh",
        "-N",
        "-p",
        &port,
        "-l",
        "tester",
        "127.0.0.1",
        "--no-agent",
        "-L",
        &lspec,
        "-R",
        &rspec,
    ]);
    c.stdin(Stdio::null());
    let mut child = Kill(c.spawn().unwrap());
    let err = child.0.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(err).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let (mut lport, mut rport) = (None, None);
    let mut seen = Vec::new();
    while lport.is_none() || rport.is_none() {
        let line = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("no forward lines: {seen:?}"));
        // "lb: -L 127.0.0.1:PORT -> 127.0.0.1:ECHO (from ...)"
        if let Some(rest) = line.strip_prefix("lb: -L 127.0.0.1:") {
            lport = rest.split(' ').next().and_then(|p| p.parse::<u16>().ok());
        }
        // "lb: -R [127.0.0.1]:SSHPORT port PORT -> 127.0.0.1:ECHO here"
        if line.starts_with("lb: -R ")
            && let Some(rest) = line.split(" port ").nth(1)
        {
            rport = rest.split(' ').next().and_then(|p| p.parse::<u16>().ok());
        }
        seen.push(line);
    }
    let (lport, rport) = (lport.unwrap(), rport.unwrap());
    assert_eq!(echo_through(lport, b"L1").unwrap(), b"echo:L1");
    assert_eq!(echo_through(rport, b"R1").unwrap(), b"echo:R1");
    // No pane, no bootstrap: nothing exec'd on the remote host.
    assert!(r.ssh.execs.lock().unwrap().is_empty());
    // The connection drops: -N reconnects on its own and asks for the same remote port again.
    r.ssh.drop_sessions();
    let t = std::time::Instant::now();
    while echo_through(rport, b"R2").as_deref() != Some(b"echo:R2".as_slice()) {
        assert!(t.elapsed().as_secs() < 30, "-R did not come back");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(echo_through(lport, b"L2").unwrap(), b"echo:L2");
    assert!(r.ssh.logins.load(Ordering::Relaxed) >= 2);
    // A bad spec fails before anything connects.
    let o = r.lb(&["ssh", "-N", "-L", "nope", "127.0.0.1"], None);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("-L nope"), "{}", stderr(&o));
    let o = r.lb(
        &["ssh", "-N", "-p", &port, "-l", "tester", "127.0.0.1"],
        None,
    );
    assert!(stderr(&o).contains("-N needs"), "{}", stderr(&o));
}

#[test]
fn connect_ssh_saves_forwards_and_lb_ssh_keeps_them() {
    let r = rig("sshsave", true);
    let port = r.port();
    let o = r.lb(
        &[
            "--json",
            "connect",
            "ssh",
            "tester@127.0.0.1",
            "--port",
            &port,
            "--remote-home",
            r.remote_home(),
            "--name",
            "box",
            "-L",
            "8080:web:80",
            "-R",
            "0:localhost:3000",
            "-A",
            "-J",
            "none",
        ],
        None,
    );
    json_of(&o);
    let entry = || -> Value {
        let reg: Value =
            serde_json::from_str(&std::fs::read_to_string(r.local.join("servers.json")).unwrap())
                .unwrap();
        reg["servers"][0]["ssh"].clone()
    };
    let e = entry();
    assert_eq!(e["local_forwards"], serde_json::json!(["8080:web:80"]));
    assert_eq!(
        e["remote_forwards"],
        serde_json::json!(["0:localhost:3000"])
    );
    assert_eq!(e["forward_agent"], true);
    assert_eq!(e["jump"], "none");
    // `lb ssh` to the same server re-registers it but keeps what connect saved.
    let o = r.lb(
        &[
            "--json",
            "ssh",
            "-p",
            &port,
            "-l",
            "tester",
            "127.0.0.1",
            "--name",
            "box",
            "--remote-home",
            r.remote_home(),
            "--no-agent",
            "--",
            "sleep",
            "30",
        ],
        None,
    );
    json_of(&o);
    let e = entry();
    assert_eq!(e["local_forwards"], serde_json::json!(["8080:web:80"]));
    assert_eq!(e["forward_agent"], true);
    // The OpenSSH path does not take them.
    let o = r.lb(&["connect", "ssh", "x", "--openssh", "-L", "1:h:2"], None);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("native client"), "{}", stderr(&o));
}

#[test]
fn agent_forwarding_reaches_new_panes() {
    let r = rig("sshagent", true);
    let port = r.port();
    let sock = r.user.join("agent.sock");
    let held = random_key();
    let _agent = r._rt.block_on(lb_remote::testing::start_agent(
        &sock,
        std::slice::from_ref(&held),
    ));
    let out = r.user.join("auth-sock.txt");
    let script = format!(
        "printf '%s' \"$SSH_AUTH_SOCK\" > {}; sleep 30",
        out.display()
    );
    let mut c = r.cmd(&[
        "--json",
        "ssh",
        "-A",
        "-p",
        &port,
        "-l",
        "tester",
        "127.0.0.1",
        "--remote-home",
        r.remote_home(),
        "--",
        "sh",
        "-c",
        &script,
    ]);
    c.env("SSH_AUTH_SOCK", &sock).stdin(Stdio::null());
    let o = c.output().unwrap();
    let v = json_of(&o);
    assert!(v["pane"].is_string());
    assert_eq!(r.ssh.agent_requests.load(Ordering::Relaxed), 1);
    let got = r.remote.until(20, "the pane wrote SSH_AUTH_SOCK", || {
        std::fs::read_to_string(&out).ok().filter(|s| !s.is_empty())
    });
    let link = PathBuf::from(format!("{}/ssh-agent.sock", r.remote_home()));
    assert_eq!(PathBuf::from(&got), link);
    let target = std::fs::read_link(&link).unwrap();
    assert!(
        target.to_string_lossy().contains(".lb-test-agent"),
        "the link points at the session's forwarded socket: {target:?}"
    );
    // Without -A: no request, and the pane gets no such variable from us.
    let o = r.lb(
        &[
            "--json",
            "ssh",
            "-p",
            &port,
            "-l",
            "tester",
            "127.0.0.1",
            "--remote-home",
            r.remote_home(),
            "--no-agent",
            "--",
            "sleep",
            "30",
        ],
        None,
    );
    json_of(&o);
    assert_eq!(r.ssh.agent_requests.load(Ordering::Relaxed), 1);
}

/// Without a command it is a shell in a new tab.
#[test]
fn ssh_without_a_command_opens_a_shell() {
    let r = rig("sshshell", true);
    let port = r.port();
    let o = r.lb(
        &[
            "--json",
            "ssh",
            "-p",
            &port,
            "-l",
            "tester",
            "127.0.0.1",
            "--remote-home",
            r.remote_home(),
            "--no-agent",
        ],
        None,
    );
    let v = json_of(&o);
    assert!(v["pane"].is_string(), "{v}");
}
