//! `lb ssh` and native `lb connect ssh` end to end, over loopback only: an in-process russh
//! server (lb_remote::testing, keys generated per run) in front of a real ladybirdd in a temp home.
#![cfg(unix)]

mod common;

use common::Server;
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
        let _ = std::fs::remove_dir_all(&self.user);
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
    let user = PathBuf::from(format!(
        "/tmp/lbs-{}-{}",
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
