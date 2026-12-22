//! `lb config check` runs offline: it never starts or contacts a server.

use std::path::{Path, PathBuf};
use std::process::Command;

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("lb-cfgcmd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn lb(home: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_lb"))
        .args(args)
        .env("LADYBIRD_HOME", home)
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env_remove("LADYBIRD_SERVER")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), text)
}

fn no_server_started(home: &Path) {
    assert!(!home.join("server.json").exists(), "a server was started");
    assert!(!home.join("ladybird.sock").exists(), "a server was started");
}

#[test]
fn check_clean_home_is_ok() {
    let h = home("clean");
    std::fs::write(h.join("init.lua"), "ladybird.set { padding = 12 }\n").unwrap();
    let (code, out) = lb(&h, &["config", "check"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("init.lua: ok"), "{out}");
    assert!(out.contains("0 errors, 0 warnings"), "{out}");
    no_server_started(&h);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn check_broken_init_fails_with_line() {
    let h = home("broken");
    std::fs::write(
        h.join("init.lua"),
        "ladybird.set { padding = 12 }\nthis is not lua\n",
    )
    .unwrap();
    let (code, out) = lb(&h, &["config", "check"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("error: init.lua:2"), "{out}");
    let (code, json) = lb(&h, &["--json", "config", "check"]);
    assert_eq!(code, 1);
    let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
    assert_eq!(v["ok"], false);
    no_server_started(&h);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn check_unknown_setting_suggests() {
    let h = home("typo");
    std::fs::write(h.join("init.lua"), "ladybird.set { paddin = 4 }\n").unwrap();
    let (code, out) = lb(&h, &["config", "check"]);
    assert_eq!(code, 0, "warnings alone are not errors: {out}");
    assert!(out.contains("did you mean \"padding\""), "{out}");
    no_server_started(&h);
    let _ = std::fs::remove_dir_all(&h);
}

#[test]
fn path_and_docs_offline() {
    let h = home("path");
    let (code, out) = lb(&h, &["config", "path"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("init.lua (missing)") && out.contains("settings.lua (missing)"),
        "{out}"
    );
    let (code, out) = lb(&h, &["config", "docs"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("# Configuration"), "{out}");
    no_server_started(&h);
    let _ = std::fs::remove_dir_all(&h);
}

/// `lb ... | grep -q` closes stdout early: lb must exit 0 without "Broken pipe" on stderr.
#[test]
fn closed_stdout_exits_quietly() {
    use std::process::Stdio;
    let h = home("epipe");
    for args in [&["config", "docs"][..], &["--json", "config", "path"][..]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lb"))
            .args(args)
            .env("LADYBIRD_HOME", &h)
            .env("LADYBIRD_NO_OSASCRIPT", "1")
            .env_remove("LADYBIRD_SERVER")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take()); // reader goes away before lb writes
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("Broken pipe"), "{args:?} stderr: {err}");
        assert_eq!(out.status.code(), Some(0), "{args:?} stderr: {err}");
    }
    no_server_started(&h);
}
