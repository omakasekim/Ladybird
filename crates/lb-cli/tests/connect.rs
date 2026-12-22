//! Integration tests for `lb connect`, `lb disconnect`, `lb servers`, `lb known`,
//! `--server NAME|URL`, and clear-text token policy.

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let id = N.fetch_add(1, Ordering::Relaxed);
        // Short path under /tmp so Unix sockets stay well under macOS's 104-byte limit.
        let p = PathBuf::from(format!("/tmp/lbr-{tag}-{}-{id}", std::process::id()));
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

struct ServerGuard {
    child: Child,
    home: PathBuf,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_lb"))
            .args(["--home"])
            .arg(&self.home)
            .arg("kill-server")
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env("LADYBIRD_NO_AUTOSTART", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                _ if Instant::now() >= deadline => break,
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ladybirdd_bin() -> PathBuf {
    let lb = Path::new(env!("CARGO_BIN_EXE_lb"));
    let bin = lb.with_file_name("ladybirdd");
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
}

fn write_fake_ssh(dir: &Path) -> PathBuf {
    let path = dir.join("fake-ssh");
    let script = r#"#!/bin/sh
set -eu
ctl=""
op=""
fwd=""
is_master=0
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o)
      shift
      case "$1" in
        ControlPath=*) ctl="${1#ControlPath=}" ;;
      esac
      ;;
    -O)
      shift
      op="$1"
      ;;
    -L)
      shift
      fwd="$1"
      ;;
    -N)
      is_master=1
      ;;
    --)
      shift
      break
      ;;
  esac
  shift
done
marker="${ctl}.alive"
if [ "$#" -ge 2 ]; then
  shift
  cmd="$1"
  LADYBIRD_HOME="$FAKE_REMOTE_HOME" exec /bin/sh -c "$cmd"
fi
case "$op" in
  check)
    [ -f "$marker" ]
    exit $?
    ;;
  exit)
    rm -f "$marker"
    exit 0
    ;;
  forward)
    local_sock="${fwd%%:*}"
    remote_sock="${fwd#*:}"
    mkdir -p "$(dirname "$local_sock")"
    rm -f "$local_sock"
    ln -s "$remote_sock" "$local_sock"
    exit 0
    ;;
  cancel)
    local_sock="${fwd%%:*}"
    rm -f "$local_sock"
    exit 0
    ;;
esac
if [ "$is_master" -eq 1 ]; then
  mkdir -p "$(dirname "$marker")"
  : > "$marker"
  # Like `ssh -f`: a backgrounded master keeps our stdout/stderr open. lb must not wait for them.
  sleep 4 &
  exit 0
fi
echo "fake-ssh: unexpected args" >&2
exit 99
"#;
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn lb_cmd(home: &Path, args: &[&str], extra_env: &[(&str, &Path)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lb"));
    cmd.args(args)
        .env("LADYBIRD_HOME", home)
        .env("LADYBIRD_NO_AUTOSTART", "1")
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env_remove("LADYBIRD_SERVER")
        .env_remove("LADYBIRD_TOKEN")
        .env_remove("LADYBIRD_FINGERPRINT")
        .env_remove("LADYBIRD_PANE")
        .env("NO_COLOR", "1");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn ssh_connect_ls_servers_reconnect_and_disconnect() {
    let tmp = TempDir::new("ssh");
    let local_home = tmp.path().join("l");
    let remote_home = tmp.path().join("r");
    let user_home = tmp.path().join("u");
    std::fs::create_dir_all(&local_home).unwrap();
    std::fs::create_dir_all(&remote_home).unwrap();
    std::fs::create_dir_all(&user_home).unwrap();

    let fake_ssh = write_fake_ssh(tmp.path());
    let server_bin = ladybirdd_bin();

    let child = Command::new(&server_bin)
        .args(["--home"])
        .arg(&remote_home)
        .args(["--port", "0", "--no-restore"])
        .env("HOME", &user_home)
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawning ladybirdd");
    let _guard = ServerGuard {
        child,
        home: remote_home.clone(),
    };

    // Wait for ladybirdd socket and server.json.
    let remote_sock = remote_home.join("ladybird.sock");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(remote_home.join("server.json").is_file()
        && std::os::unix::net::UnixStream::connect(&remote_sock).is_ok())
    {
        assert!(Instant::now() < deadline, "ladybirdd did not start in time");
        std::thread::sleep(Duration::from_millis(20));
    }

    let ssh_env = [
        ("LADYBIRD_SSH", fake_ssh.as_path()),
        ("FAKE_REMOTE_HOME", remote_home.as_path()),
    ];

    // Connect over fake ssh.
    let t0 = Instant::now();
    let o = lb_cmd(
        &local_home,
        &[
            "connect",
            "ssh",
            "me@fakehost",
            "--name",
            "fake",
            "--remote-home",
            remote_home.to_str().unwrap(),
        ],
        &ssh_env,
    );
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "lb connect waited for the backgrounded ssh master's stdio"
    );
    assert!(
        o.status.success(),
        "stdout={} stderr={}",
        stdout(&o),
        stderr(&o)
    );
    let out = stdout(&o);
    assert!(
        out.contains("connected fake (me@fakehost): ladybirdd "),
        "{out}"
    );
    assert!(out.contains("sessions. Try: lb --server fake ls"), "{out}");

    // servers.json exists with mode 0600 and the expected SSH entry.
    let reg_path = local_home.join("servers.json");
    let mode = std::fs::metadata(&reg_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "servers.json mode must be 0600");
    let reg: Value = serde_json::from_slice(&std::fs::read(&reg_path).unwrap()).unwrap();
    let entry = &reg["servers"][0];
    assert_eq!(entry["name"], "fake");
    assert_eq!(entry["transport"], "ssh");
    assert_eq!(entry["ssh"]["target"], "me@fakehost");
    assert_eq!(entry["ssh"]["remote_socket"], remote_sock.to_str().unwrap());

    // `lb --server fake ls --json` works through the forwarded symlink socket.
    let o = lb_cmd(&local_home, &["--server", "fake", "ls", "--json"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let ls: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(ls["sessions"].is_array(), "{ls}");

    // `lb servers --json` reports it up.
    let o = lb_cmd(&local_home, &["servers", "--json"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let sv: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(sv["servers"][0]["name"], "fake");
    assert_eq!(sv["servers"][0]["up"], true);
    let o = lb_cmd(&local_home, &["servers"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    assert!(stdout(&o).contains("fake"), "{}", stdout(&o));
    assert!(stdout(&o).contains("up"), "{}", stdout(&o));

    // Removing the local socket causes `lb --server fake` to re-establish via ssh.
    let local_sock = local_home.join("remote").join("fake.sock");
    std::fs::remove_file(&local_sock).unwrap();
    let o = lb_cmd(&local_home, &["--server", "fake", "ls", "--json"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    assert!(local_sock.exists(), "forwarded socket should be recreated");

    // `lb disconnect fake` tears down without forgetting.
    let o = lb_cmd(&local_home, &["disconnect", "fake"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let o = lb_cmd(&local_home, &["servers", "--json"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let sv: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(sv["servers"][0]["up"], false);

    // `lb disconnect fake --forget` removes it from servers.json.
    let o = lb_cmd(&local_home, &["disconnect", "fake", "--forget"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let o = lb_cmd(&local_home, &["servers", "--json"], &ssh_env);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let sv: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(sv["servers"].as_array().unwrap().len(), 0);
}

#[test]
fn token_policy_fails_fast_without_connecting() {
    let tmp = TempDir::new("tok");
    let start = Instant::now();
    let o = lb_cmd(
        tmp.path(),
        &["--server", "ws://10.255.255.1:7711", "--token", "x", "ls"],
        &[],
    );
    let elapsed = start.elapsed();
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("refusing to send the token in clear text"),
        "stderr={}",
        stderr(&o)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "token policy check must not attempt TCP (took {elapsed:?})"
    );

    let start = Instant::now();
    let o = lb_cmd(
        tmp.path(),
        &["--token", "x", "connect", "ws://10.255.255.1:7711"],
        &[],
    );
    assert!(!o.status.success());
    assert!(
        stderr(&o).contains("refusing to send the token in clear text"),
        "stderr={}",
        stderr(&o)
    );
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn unknown_server_lists_known_and_servers_hides_tokens() {
    let tmp = TempDir::new("reg");
    let reg = json!({
        "version": 1,
        "servers": [
            {
                "name": "alpha",
                "transport": "ws",
                "url": "wss://alpha.example:7711/ws",
                "token": "SUPER_SECRET_TOKEN_XYZ",
                "added_at": 1
            },
            {
                "name": "beta",
                "transport": "ws",
                "url": "ws://127.0.0.1:7711/ws",
                "added_at": 2
            }
        ]
    });
    std::fs::write(
        tmp.path().join("servers.json"),
        serde_json::to_vec_pretty(&reg).unwrap(),
    )
    .unwrap();

    let o = lb_cmd(tmp.path(), &["--server", "nope", "ls"], &[]);
    assert!(!o.status.success());
    let err = stderr(&o);
    assert!(err.contains("unknown server"), "{err}");
    assert!(err.contains("alpha") && err.contains("beta"), "{err}");

    let o = lb_cmd(tmp.path(), &["servers"], &[]);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("alpha") && out.contains("wss://alpha.example:7711/ws"),
        "{out}"
    );
    assert!(out.contains("-"), "{out}");
    assert!(
        !out.contains("SUPER_SECRET_TOKEN_XYZ"),
        "human output must never leak tokens: {out}"
    );

    // Disconnecting a ws entry removes it from servers.json.
    let o = lb_cmd(tmp.path(), &["disconnect", "alpha"], &[]);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let o = lb_cmd(tmp.path(), &["servers", "--json"], &[]);
    let sv: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(sv["servers"].as_array().unwrap().len(), 1);
    assert_eq!(sv["servers"][0]["name"], "beta");
}

#[test]
fn known_list_and_forget() {
    let tmp = TempDir::new("known");
    let fp1 = format!("sha256:{}", "11".repeat(32));
    let fp2 = format!("sha256:{}", "22".repeat(32));
    let known = json!({
        "version": 1,
        "servers": {
            "box:7711": { "fingerprint": fp1, "added_at": 1 },
            "[::1]:7712": { "fingerprint": fp2, "added_at": 2 }
        }
    });
    std::fs::write(
        tmp.path().join("known_servers.json"),
        serde_json::to_vec_pretty(&known).unwrap(),
    )
    .unwrap();

    let o = lb_cmd(tmp.path(), &["known"], &[]);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("box:7711") && out.contains(&fp1), "{out}");
    assert!(out.contains("[::1]:7712") && out.contains(&fp2), "{out}");

    let o = lb_cmd(tmp.path(), &["known", "forget", "box:7711"], &[]);
    assert!(o.status.success(), "stderr={}", stderr(&o));

    let o = lb_cmd(tmp.path(), &["known", "list", "--json"], &[]);
    assert!(o.status.success(), "stderr={}", stderr(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v["servers"].get("box:7711").is_none());
    assert_eq!(v["servers"]["[::1]:7712"]["fingerprint"], fp2);

    // Forgetting an unknown host:port fails clearly.
    let o = lb_cmd(tmp.path(), &["known", "forget", "box:7711"], &[]);
    assert!(!o.status.success());
    assert!(stderr(&o).contains("no known server"), "{}", stderr(&o));
}
