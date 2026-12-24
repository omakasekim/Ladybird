//! First-run experience: `lb completions` (with live candidates), `lb __complete`, `lb init`,
//! `lb theme import` and the man pages. Everything runs in temp homes; nothing touches the
//! real ~/.ladybird or rc files.

mod common;

use common::Server;
use lb_common::testdir;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

const LB: &str = env!("CARGO_BIN_EXE_lb");
const FIX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/themes");

/// A temp dir with `user/` (HOME) and `lbhome/` (LADYBIRD_HOME), removed on drop.
struct Tmp(PathBuf);

impl std::ops::Deref for Tmp {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        testdir::remove(&self.0);
    }
}

fn tmp(name: &str) -> Tmp {
    let d = testdir::short_root().join(format!("lbdx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("user")).unwrap();
    std::fs::create_dir_all(d.join("lbhome")).unwrap();
    Tmp(d)
}

/// `lb` with HOME=<dir>/user and LADYBIRD_HOME=<dir>/lbhome; `stdin` is fed and closed.
fn lb_in(dir: &Path, args: &[&str], stdin: &str) -> Output {
    let mut c = Command::new(LB)
        .args(args)
        .env("HOME", dir.join("user"))
        .env("LADYBIRD_HOME", dir.join("lbhome"))
        .env("LADYBIRD_NO_OSASCRIPT", "1")
        .env("LADYBIRD_NO_AUTOSTART", "1")
        .env("SHELL", "/bin/zsh")
        .env("NO_COLOR", "1")
        .env_remove("ZDOTDIR")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("LADYBIRD_SERVER")
        .env_remove("LADYBIRD_PANE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(mut i) = c.stdin.take() {
        let _ = i.write_all(stdin.as_bytes());
    }
    c.wait_with_output().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn no_server(dir: &Path) {
    let h = dir.join("lbhome");
    assert!(!h.join("server.json").exists(), "a server was started");
    assert!(!h.join("ladybird.sock").exists(), "a server was started");
}

// ---- completions ----

#[test]
fn live_candidates_from_a_running_server() {
    let srv = Server::start("dxcomp");
    let out = srv.json(&["run", "--label", "tests", "--", "cat"]);
    let id = out["pane"]["id"].as_str().unwrap().to_string();
    let o = srv.lb(&["__complete", "targets", "--shell", "zsh"]);
    let s = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(o.status.success());
    assert!(
        s.lines().any(|l| l.starts_with(&format!("{id}:tests"))),
        "{s}"
    );
    assert!(
        s.lines().any(|l| l.starts_with(&format!("tests:{id}"))),
        "{s}"
    );
    let o = srv.lb(&["__complete", "sessions", "--shell", "fish"]);
    let s = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(s.lines().any(|l| l.starts_with("s")), "{s}");

    // The real bash script, driven the way bash's completion would: `lb wait <TAB>`.
    let script = srv.home.join("lb.bash");
    let o = srv.lb(&["completions", "bash"]);
    std::fs::write(&script, &o.stdout).unwrap();
    let bin = Path::new(LB).parent().unwrap();
    let drive = |words: &str, cword: usize| -> String {
        let o = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "source '{}'; COMP_WORDS=({words}); COMP_CWORD={cword}; _lb_dynamic lb \"${{COMP_WORDS[COMP_CWORD]}}\" \"${{COMP_WORDS[COMP_CWORD-1]}}\"; printf '%s\\n' \"${{COMPREPLY[@]}}\"",
                script.display()
            ))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("LADYBIRD_HOME", &srv.home)
            .env_remove("LADYBIRD_SERVER")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", text(&o));
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let got = drive("lb wait ''", 2);
    assert!(
        got.lines().any(|l| l == "tests") && got.lines().any(|l| l == id),
        "{got}"
    );
    let got = drive("lb --home /x capture te", 4);
    assert_eq!(got.trim(), "tests");
    // Not a target position: clap's static completion (subcommand names) answers.
    let got = drive("lb wai", 1);
    assert_eq!(got.trim(), "wait");
}

#[test]
fn complete_is_silent_and_starts_nothing_without_a_server() {
    let d = tmp("nosrv");
    let t = Instant::now();
    let o = lb_in(&d, &["__complete", "targets", "--shell", "bash"], "");
    assert!(o.status.success());
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "{}", text(&o));
    assert!(t.elapsed() < Duration::from_secs(2));
    no_server(&d);
}

#[cfg(unix)]
#[test]
fn complete_gives_up_on_a_wedged_server() {
    let d = tmp("wedged");
    let sock = d.join("lbhome/ladybird.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    // Accepts and then never answers.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for c in l.incoming().flatten() {
            held.push(c);
        }
    });
    let t = Instant::now();
    let o = lb_in(&d, &["__complete", "targets"], "");
    assert!(o.status.success());
    assert!(o.stdout.is_empty() && o.stderr.is_empty(), "{}", text(&o));
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
}

#[test]
fn scripts_load_in_zsh_and_bash() {
    let d = tmp("load");
    for (sh, code) in [
        (
            "zsh",
            "autoload -Uz compinit; compinit -D; eval \"$(lb completions zsh)\"; whence -w _lb_targets >/dev/null && print -r -- ${_comps[lb]}",
        ),
        ("bash", "eval \"$(lb completions bash)\"; complete -p lb"),
    ] {
        let Ok(o) = Command::new(sh)
            .arg(if sh == "zsh" { "-fc" } else { "-c" })
            .arg(code)
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin",
                    Path::new(LB).parent().unwrap().display()
                ),
            )
            .env("HOME", d.join("user"))
            .env("LADYBIRD_HOME", d.join("lbhome"))
            .output()
        else {
            continue;
        };
        let s = text(&o);
        assert!(o.status.success(), "{sh}: {s}");
        assert!(
            s.contains(if sh == "zsh" { "_lb" } else { "_lb_dynamic" }),
            "{sh}: {s}"
        );
    }
    no_server(&d);
}

// ---- lb init ----

#[test]
fn init_yes_sets_up_once_and_is_idempotent() {
    let d = tmp("inityes");
    let rc = d.join("user/.zshrc");
    std::fs::write(&rc, "export MINE=1").unwrap();
    let o = lb_in(&d, &["init", "--yes", "--no-probe"], "");
    let out = text(&o);
    assert!(
        out.contains("# >>> ladybird >>>"),
        "shows the lines first: {out}"
    );
    let first = std::fs::read_to_string(&rc).unwrap();
    assert!(
        first.starts_with("export MINE=1\n\n# >>> ladybird >>>"),
        "{first}"
    );
    assert!(first.contains("lb completions zsh"));
    let init = d.join("lbhome/init.lua");
    assert!(
        std::fs::read_to_string(&init)
            .unwrap()
            .contains("local lb = ladybird")
    );
    assert!(
        out.contains("lb doctor") || out.contains("Checking the install"),
        "{out}"
    );
    assert!(!out.contains("readable by others"), "{out}");

    // The starter config is valid as written.
    let o = lb_in(&d, &["config", "check"], "");
    assert!(o.status.success(), "{}", text(&o));

    // Second run: nothing changes.
    std::fs::write(&init, "-- mine\n").unwrap();
    let o = lb_in(&d, &["init", "--yes", "--no-probe"], "");
    let out = text(&o);
    assert!(out.contains("already set up"), "{out}");
    assert!(out.contains("exists; left as is"), "{out}");
    assert_eq!(std::fs::read_to_string(&rc).unwrap(), first);
    assert_eq!(std::fs::read_to_string(&init).unwrap(), "-- mine\n");
    no_server(&d);
}

/// The rc blocks really work: a new zsh / bash registers the completion from the cached script,
/// and a second shell reuses the cache instead of running `lb` again.
#[test]
fn init_blocks_work_in_real_shells() {
    let d = tmp("initrun");
    let bin = Path::new(LB).parent().unwrap().to_path_buf();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    for (sh, args) in [
        ("zsh", vec!["init", "--yes", "--no-probe", "--shell", "zsh"]),
        (
            "bash",
            vec!["init", "--yes", "--no-probe", "--shell", "bash"],
        ),
    ] {
        let o = lb_in(&d, &args, "");
        assert!(text(&o).contains("updated"), "{}", text(&o));
        let (rc, check) = if sh == "zsh" {
            (".zshrc", "print -r -- ${_comps[lb]}")
        } else {
            (".bashrc", "complete -p lb")
        };
        let cache = d.join(if sh == "zsh" {
            "user/.cache/ladybird/_lb"
        } else {
            "user/.cache/ladybird/lb.bash"
        });
        let run = || {
            let o = Command::new(sh)
                .arg(if sh == "zsh" { "-fc" } else { "-c" })
                .arg(format!("source ~/{rc}; {check}"))
                .env("HOME", d.join("user"))
                .env("PATH", &path)
                .env("LADYBIRD_HOME", d.join("lbhome"))
                .output()
                .unwrap();
            assert!(o.status.success(), "{sh}: {}", text(&o));
            String::from_utf8_lossy(&o.stdout).to_string()
        };
        let out = run();
        assert!(
            out.contains(if sh == "zsh" { "_lb" } else { "_lb_dynamic" }),
            "{sh}: {out}"
        );
        let m1 = std::fs::metadata(&cache).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        run();
        let m2 = std::fs::metadata(&cache).unwrap().modified().unwrap();
        assert_eq!(m1, m2, "{sh}: cache regenerated although lb did not change");
    }
}

#[test]
fn init_asks_and_eof_means_no() {
    let d = tmp("initno");
    let o = lb_in(&d, &["init", "--no-probe"], "");
    let out = text(&o);
    assert!(out.contains("[y/N]"), "{out}");
    assert!(!d.join("user/.zshrc").exists(), "rc edited without consent");
    assert!(!d.join("lbhome/init.lua").exists());
    assert!(!d.join("lbhome/settings.lua").exists());
    no_server(&d);
}

#[test]
fn init_interactive_answers_and_symlinked_rc() {
    let d = tmp("initask");
    // A dotfile manager's symlink must stay a symlink.
    let real = d.join("user/dotfiles-zshrc");
    std::fs::write(&real, "# dotfiles\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, d.join("user/.zshrc")).unwrap();
    let o = lb_in(&d, &["--json", "init", "--no-probe"], "y\n\n3\n");
    let v: serde_json::Value =
        serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(&o)));
    assert_eq!(v["rc"]["status"], "written", "{v}");
    assert_eq!(v["init_lua"]["status"], "written", "{v}");
    assert_eq!(v["theme"]["status"], "set", "{v}");
    let theme = v["theme"]["theme"].as_str().unwrap().to_string();
    let settings = std::fs::read_to_string(d.join("lbhome/settings.lua")).unwrap();
    assert!(settings.contains(&theme), "{settings}");
    #[cfg(unix)]
    assert!(
        std::fs::symlink_metadata(d.join("user/.zshrc"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::read_to_string(&real)
            .unwrap()
            .contains("lb completions zsh")
    );
    assert!(v["doctor"]["checks"].is_array(), "{v}");
}

#[test]
fn init_other_shells() {
    let d = tmp("initfish");
    let o = lb_in(
        &d,
        &[
            "init",
            "--yes",
            "--no-probe",
            "--shell",
            "fish",
            "--theme",
            "nord",
        ],
        "",
    );
    let out = text(&o);
    let f = std::fs::read_to_string(d.join("user/.config/fish/conf.d/ladybird.fish")).unwrap();
    assert!(f.contains("lb completions fish | source"), "{f}");
    assert!(out.contains("Theme: Nord"), "{out}");
    let o = lb_in(
        &d,
        &["init", "--yes", "--no-probe", "--shell", "bash", "--no-rc"],
        "",
    );
    assert!(!d.join("user/.bashrc").exists(), "{}", text(&o));
    let o = lb_in(
        &d,
        &["init", "--yes", "--no-probe", "--theme", "no such theme"],
        "",
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("no theme named"), "{}", text(&o));
}

// ---- lb theme ----

#[test]
fn theme_import_list_apply() {
    let d = tmp("theme");
    let f = format!("{FIX}/dusk.itermcolors");
    let o = lb_in(&d, &["theme", "import", &f], "");
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("imported iTerm2 theme \"dusk\""),
        "{}",
        text(&o)
    );
    assert!(d.join("lbhome/themes/dusk.json").is_file());
    let o = lb_in(&d, &["theme", "import", &f], "");
    assert!(
        !o.status.success() && text(&o).contains("--force"),
        "{}",
        text(&o)
    );
    let o = lb_in(
        &d,
        &[
            "theme", "import", &f, "--force", "--name", "Dusk Two", "--apply",
        ],
        "",
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(d.join("lbhome/themes/dusk-two.json").is_file());
    let o = lb_in(&d, &["theme", "list"], "");
    let s = text(&o);
    assert!(
        s.contains("dusk  (custom)") && s.contains("Dusk Two  (custom)"),
        "{s}"
    );
    assert!(s.contains("Ladybird Night"), "{s}");
    // settings.lua now selects it, and config check knows the name.
    let o = lb_in(&d, &["config", "check"], "");
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        std::fs::read_to_string(d.join("lbhome/settings.lua"))
            .unwrap()
            .contains("Dusk Two")
    );
    // Low contrast is reported.
    let o = lb_in(
        &d,
        &["theme", "import", &format!("{FIX}/murky.conf"), "--stdout"],
        "",
    );
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("warning: foreground on background"));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["name"], "murky");
    no_server(&d);
}

// ---- man pages ----

#[test]
fn man_pages_render() {
    let d = tmp("man");
    let out = d.join("man1");
    let o = lb_in(&d, &["--json", "__man", out.to_str().unwrap()], "");
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v["files"].as_array().unwrap().len() > 40, "{v}");
    for page in ["lb.1", "lb-init.1", "ladybirdd.1", "ladybird.1"] {
        let p = out.join(page);
        assert!(p.is_file(), "{page}");
        // mandoc ships with macOS and most BSDs; skip the render check without it.
        if let Ok(o) = Command::new("mandoc").args(["-T", "utf8"]).arg(&p).output() {
            assert!(o.status.success(), "{page}: {}", text(&o));
            // Drop overstrike bold (`N\bN`).
            let mut s = String::new();
            for c in String::from_utf8_lossy(&o.stdout).chars() {
                if c == '\u{8}' {
                    s.pop();
                } else {
                    s.push(c);
                }
            }
            assert!(s.contains("NAME") && s.contains("SYNOPSIS"), "{page}: {s}");
        }
    }
}
