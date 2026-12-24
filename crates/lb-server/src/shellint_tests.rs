use super::*;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let pid = std::process::id();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ladybird-shellint-{tag}-{pid}-{ts}-{n}"));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn on_path(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file()
    })
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_string()).collect()
}

#[test]
fn install_creates_files_with_0600_and_dirs_0700() {
    let tmp = TempDir::new("install");
    install(&tmp.path).unwrap();

    let files = [
        tmp.path.join("shell/zsh/.zshenv"),
        tmp.path.join("shell/bash/ladybird.bash"),
        tmp.path.join("shell/fish/fish/vendor_conf.d/ladybird.fish"),
    ];
    for f in &files {
        assert!(f.is_file(), "missing {}", f.display());
        #[cfg(unix)]
        {
            let mode = fs::metadata(f).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "file {} mode {:o}", f.display(), mode);
        }
    }

    let dirs = [
        tmp.path.join("shell"),
        tmp.path.join("shell/zsh"),
        tmp.path.join("shell/bash"),
        tmp.path.join("shell/fish"),
        tmp.path.join("shell/fish/fish"),
        tmp.path.join("shell/fish/fish/vendor_conf.d"),
    ];
    for d in &dirs {
        assert!(d.is_dir(), "missing {}", d.display());
        #[cfg(unix)]
        {
            let mode = fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "dir {} mode {:o}", d.display(), mode);
        }
    }

    // Overwrite test: make a file readable/writable by all and mutate it, then reinstall.
    fs::write(&files[0], "stale").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&files[0], fs::Permissions::from_mode(0o644)).unwrap();
    install(&tmp.path).unwrap();
    assert!(
        fs::read_to_string(&files[0])
            .unwrap()
            .contains("__lb_precmd")
    );
    #[cfg(unix)]
    {
        let mode = fs::metadata(&files[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn inject_cases() {
    let tmp = TempDir::new("inject");
    let home = &tmp.path;
    let zsh_dir = home.join("shell/zsh").to_string_lossy().into_owned();
    let bash_rc = home
        .join("shell/bash/ladybird.bash")
        .to_string_lossy()
        .into_owned();
    let fish_dir = home.join("shell/fish").to_string_lossy().into_owned();

    let no_env = |_: &str| None;
    let with_env = |k: &str| match k {
        "ZDOTDIR" => Some("/orig/zdot".to_string()),
        "XDG_DATA_DIRS" => Some("/orig/xdg".to_string()),
        _ => None,
    };

    // ["/bin/zsh", "-l"] without ZDOTDIR
    let (argv, env) = inject(home, &s(&["/bin/zsh", "-l"]), &no_env);
    assert_eq!(argv, s(&["/bin/zsh", "-l"]));
    assert_eq!(env, vec![("ZDOTDIR".to_string(), zsh_dir.clone())]);

    // ["-zsh"] with ZDOTDIR
    let (argv, env) = inject(home, &s(&["-zsh"]), &with_env);
    assert_eq!(argv, s(&["-zsh"]));
    assert_eq!(
        env,
        vec![
            ("ZDOTDIR".to_string(), zsh_dir.clone()),
            (
                "LADYBIRD_ORIG_ZDOTDIR".to_string(),
                "/orig/zdot".to_string()
            ),
        ]
    );

    // ["bash"]
    let (argv, env) = inject(home, &s(&["bash"]), &no_env);
    assert_eq!(
        argv,
        vec![
            "bash".to_string(),
            "--rcfile".to_string(),
            bash_rc.clone(),
            "-i".to_string(),
        ]
    );
    assert!(env.is_empty());

    // ["bash", "-l"]
    let (argv, env) = inject(home, &s(&["bash", "-l"]), &no_env);
    assert_eq!(
        argv,
        vec![
            "bash".to_string(),
            "--rcfile".to_string(),
            bash_rc.clone(),
            "-i".to_string(),
        ]
    );
    assert_eq!(
        env,
        vec![("LADYBIRD_BASH_LOGIN".to_string(), "1".to_string())]
    );

    // ["-bash"]
    let (argv, env) = inject(home, &s(&["-bash"]), &no_env);
    assert_eq!(
        argv,
        vec![
            "bash".to_string(),
            "--rcfile".to_string(),
            bash_rc,
            "-i".to_string(),
        ]
    );
    assert_eq!(
        env,
        vec![("LADYBIRD_BASH_LOGIN".to_string(), "1".to_string())]
    );

    // ["fish"] without XDG_DATA_DIRS
    let (argv, env) = inject(home, &s(&["fish"]), &no_env);
    assert_eq!(argv, s(&["fish"]));
    assert_eq!(
        env,
        vec![
            (
                "XDG_DATA_DIRS".to_string(),
                format!("{fish_dir}:{DEFAULT_XDG_DATA_DIRS}"),
            ),
            ("LADYBIRD_XDG_DIR".to_string(), fish_dir.clone()),
        ]
    );

    // ["fish"] with XDG_DATA_DIRS
    let (argv, env) = inject(home, &s(&["fish"]), &with_env);
    assert_eq!(argv, s(&["fish"]));
    assert_eq!(
        env,
        vec![
            ("XDG_DATA_DIRS".to_string(), format!("{fish_dir}:/orig/xdg")),
            ("LADYBIRD_XDG_DIR".to_string(), fish_dir),
        ]
    );

    // ["vim"]
    let (argv, env) = inject(home, &s(&["vim"]), &with_env);
    assert_eq!(argv, s(&["vim"]));
    assert!(env.is_empty());
}

#[test]
fn zsh_integration_sources_user_files_restores_zdotdir_and_installs_hook() {
    if !on_path("zsh") {
        eprintln!("skipping zsh test: zsh not on PATH");
        return;
    }
    let lb_home = TempDir::new("zsh-lb");
    let user_home = TempDir::new("zsh-user");
    install(&lb_home.path).unwrap();

    fs::write(user_home.path.join(".zshenv"), "export USERENV=1\n").unwrap();
    fs::write(user_home.path.join(".zshrc"), "export USERRC=1\n").unwrap();

    let (argv, env) = inject(
        &lb_home.path,
        &s(&[
            "zsh",
            "-i",
            "-c",
            "printf '%s|%s|%s|%s\\n' \"$USERENV\" \"$USERRC\" \"$ZDOTDIR\" \"$(whence -w __lb_precmd)\"",
        ]),
        &|_| None,
    );

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env_remove("ZDOTDIR")
        .env_remove("LADYBIRD_ORIG_ZDOTDIR")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "zsh failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("1|1||__lb_precmd: function"),
        "unexpected zsh stdout: {stdout:?} stderr: {stderr:?}"
    );
}

#[test]
fn zsh_osc7_encodes_space_percent_and_utf8() {
    if !on_path("zsh") {
        eprintln!("skipping zsh osc7 test: zsh not on PATH");
        return;
    }
    let lb_home = TempDir::new("zsh-osc7-lb");
    let user_home = TempDir::new("zsh-osc7-user");
    let weird_dir = user_home.path.join("a b%c é");
    fs::create_dir_all(&weird_dir).unwrap();
    install(&lb_home.path).unwrap();

    let (argv, env) = inject(
        &lb_home.path,
        &s(&["zsh", "-i", "-c", "__lb_osc7"]),
        &|_| None,
    );
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&weird_dir)
        .env_remove("ZDOTDIR")
        .env_remove("LADYBIRD_ORIG_ZDOTDIR")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\x1b]7;file://") && stdout.contains("a%20b%25c%20%C3%A9\x07"),
        "unexpected zsh osc7 stdout: {stdout:?}"
    );
}

#[test]
fn bash_integration_sources_bashrc_keeps_prompt_command_and_guards_ps1() {
    if !on_path("bash") {
        eprintln!("skipping bash test: bash not on PATH");
        return;
    }
    let lb_home = TempDir::new("bash-lb");
    let user_home = TempDir::new("bash-user");
    install(&lb_home.path).unwrap();

    fs::write(
        user_home.path.join(".bashrc"),
        "export USERRC=42\nPROMPT_COMMAND='__user_pc'\n",
    )
    .unwrap();

    let script = r#"__lb_update_ps1; printf 'VAR=%s\nPC=%s\nPS1_COUNT=%s\n' "$USERRC" "$PROMPT_COMMAND" "$(printf '%s' "$PS1" | awk '{print gsub(/133;B/, "")}')""#;
    let (argv, env) = inject(&lb_home.path, &s(&["bash", "-i", "-c", script]), &|_| None);

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env_remove("LADYBIRD_BASH_LOGIN")
        .env_remove("PROMPT_COMMAND")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "bash failed: stdout={stdout} stderr={stderr}"
    );
    assert!(stdout.contains("VAR=42"), "stdout={stdout:?}");
    assert!(
        stdout.contains("PC=__lb_prompt_cmd; __user_pc"),
        "stdout={stdout:?}"
    );
    assert!(stdout.contains("PS1_COUNT=1"), "stdout={stdout:?}");
}

#[test]
fn bash_osc7_encodes_space_percent_and_utf8() {
    if !on_path("bash") {
        eprintln!("skipping bash osc7 test: bash not on PATH");
        return;
    }
    let lb_home = TempDir::new("bash-osc7-lb");
    let user_home = TempDir::new("bash-osc7-user");
    let weird_dir = user_home.path.join("a b%c é");
    fs::create_dir_all(&weird_dir).unwrap();
    install(&lb_home.path).unwrap();

    let (argv, env) = inject(
        &lb_home.path,
        &s(&["bash", "-i", "-c", "__lb_osc7"]),
        &|_| None,
    );
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&weird_dir)
        .env_remove("LADYBIRD_BASH_LOGIN")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("\x1b]7;file://") && stdout.contains("a%20b%25c%20%C3%A9\x07"),
        "unexpected bash osc7 stdout: {stdout:?}"
    );
}

#[test]
fn bash_preserves_exit_status_and_skips_first_d_marker() {
    if !on_path("bash") {
        eprintln!("skipping bash status test: bash not on PATH");
        return;
    }
    let lb_home = TempDir::new("bash-stat-lb");
    let user_home = TempDir::new("bash-stat-user");
    install(&lb_home.path).unwrap();

    fs::write(
        user_home.path.join(".bashrc"),
        "__user_pc() { printf 'USER_GOT=%d\\n' $?; }\nPROMPT_COMMAND='__user_pc'\n",
    )
    .unwrap();

    let script = r#"
(exit 7)
eval "$PROMPT_COMMAND"
(exit 3)
eval "$PROMPT_COMMAND"
"#;
    let (argv, env) = inject(&lb_home.path, &s(&["bash", "-i", "-c", script]), &|_| None);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env_remove("LADYBIRD_BASH_LOGIN")
        .env_remove("PROMPT_COMMAND")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("\x1b]133;D;7\x07"),
        "first prompt should not emit D: {stdout:?}"
    );
    assert!(
        stdout.contains("\x1b]133;D;3\x07"),
        "second prompt should emit D;3: {stdout:?}"
    );
    assert!(stdout.contains("USER_GOT=7"), "stdout={stdout:?}");
    assert!(stdout.contains("USER_GOT=3"), "stdout={stdout:?}");
    assert!(stdout.contains("\x1b]133;A\x07"), "missing A: {stdout:?}");
}

#[test]
fn bash_login_sources_bash_profile() {
    if !on_path("bash") {
        eprintln!("skipping bash login test: bash not on PATH");
        return;
    }
    let lb_home = TempDir::new("bash-login-lb");
    let user_home = TempDir::new("bash-login-user");
    install(&lb_home.path).unwrap();

    fs::write(
        user_home.path.join(".bash_profile"),
        "export FROM_PROFILE=yes\n",
    )
    .unwrap();

    let (argv, env) = inject(
        &lb_home.path,
        &s(&[
            "bash",
            "-l",
            "-c",
            "printf '%s|%s\\n' \"$FROM_PROFILE\" \"${LADYBIRD_BASH_LOGIN:-unset}\"",
        ]),
        &|_| None,
    );
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env_remove("LADYBIRD_BASH_LOGIN")
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(stdout.contains("yes|unset"), "stdout={stdout:?}");
}

#[test]
fn fish_integration_restores_xdg_and_defines_prompt_hook() {
    if !on_path("fish") {
        eprintln!("skipping fish test: fish not on PATH");
        return;
    }
    let lb_home = TempDir::new("fish-lb");
    let user_home = TempDir::new("fish-user");
    install(&lb_home.path).unwrap();

    let orig_xdg = "/usr/local/share:/usr/share";
    let (argv, env) = inject(
        &lb_home.path,
        &s(&[
            "fish",
            "-i",
            "-c",
            "echo XDG=$XDG_DATA_DIRS; functions -q __lb_prompt; and echo HAS_HOOK=1",
        ]),
        &|k| (k == "XDG_DATA_DIRS").then(|| orig_xdg.to_string()),
    );

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .env("HOME", &user_home.path)
        .stdin(Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "fish failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains(&format!("XDG={orig_xdg}")),
        "stdout={stdout:?}"
    );
    assert!(stdout.contains("HAS_HOOK=1"), "stdout={stdout:?}");
}

#[test]
fn zsh_pty_emits_osc_markers() {
    if !on_path("zsh") || !on_path("script") {
        eprintln!("skipping zsh pty test: zsh or script not on PATH");
        return;
    }
    let lb_home = TempDir::new("zsh-pty-lb");
    let user_home = TempDir::new("zsh-pty-user");
    install(&lb_home.path).unwrap();
    fs::write(user_home.path.join(".zshrc"), "PS1='%# '\n").unwrap();

    let (_argv, env) = inject(&lb_home.path, &s(&["zsh", "-i"]), &|_| None);
    let mut cmd = Command::new("script");
    #[cfg(target_os = "macos")]
    cmd.args(["-q", "/dev/null", "zsh", "-i"]);
    #[cfg(not(target_os = "macos"))]
    cmd.args(["-q", "-c", "zsh -i", "/dev/null"]);

    cmd.env_remove("ZDOTDIR")
        .env_remove("LADYBIRD_ORIG_ZDOTDIR")
        .env("HOME", &user_home.path)
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().unwrap();
    let mut stdout_pipe = child.stdout.take().unwrap();
    let mut stdin = child.stdin.take().unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        let mut signaled = false;
        loop {
            match stdout_pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    all.extend_from_slice(&buf[..n]);
                    if !signaled && all.windows(7).any(|w| w == b"\x1b]133;A") {
                        signaled = true;
                        let _ = tx.send(());
                    }
                }
            }
        }
        all
    });

    let saw_prompt = rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok();
    if saw_prompt {
        let _ = stdin.write_all(b"echo hi\nexit\n");
        let _ = stdin.flush();
    }
    // Keep stdin open until the shell exits so `script` does not inject ^D prematurely.
    let status = (|| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(s) = child.try_wait().unwrap() {
                return s;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                return child.wait().unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    })();
    drop(stdin);
    let raw = reader.join().unwrap();
    let stdout = String::from_utf8_lossy(&raw);
    assert!(saw_prompt, "timed out waiting for first prompt: {stdout:?}");
    assert!(status.success(), "script exited {status}: {stdout:?}");
    for marker in [
        "\x1b]133;A",
        "\x1b]133;B",
        "\x1b]133;C",
        "\x1b]133;D;0",
        "\x1b]7;file://",
    ] {
        assert!(
            stdout.contains(marker),
            "missing marker {marker:?} in pty output: {stdout:?}"
        );
    }
}

/// Security regression (SECURITY.md, bash -i): a non-interactive `bash script.sh` or
/// `bash -c cmd` must run exactly as given, without `--rcfile … -i`.
#[test]
fn bash_scripts_are_not_made_interactive() {
    let home = Path::new("/h");
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
    let no_env = |_: &str| None;
    for argv in [
        &["bash", "script.sh"][..],
        &["bash", "script.sh", "-i"],
        &["bash", "-c", "echo hi"],
        &["bash", "-lc", "echo hi"],
        &["/bin/bash", "-e", "-o", "pipefail", "run.sh", "arg"],
        &["bash", "--norc", "--", "run.sh"],
        &["-bash", "-c", "true"],
        &["bash", "--rcfile", "x", "script.sh"],
    ] {
        let (out, env) = inject(home, &s(argv), &no_env);
        assert_eq!(out, s(argv), "{argv:?} was rewritten");
        assert!(env.is_empty(), "{argv:?}");
    }
    for argv in [
        &["bash"][..],
        &["bash", "-l"],
        &["bash", "-i", "script.sh"],
        &["bash", "-s", "arg"],
        &["bash", "-o", "vi"],
        &["bash", "--norc"],
        &["bash", "-ic", "echo"],
        &["bash", "--"],
    ] {
        let (out, _) = inject(home, &s(argv), &no_env);
        assert!(out.iter().any(|a| a == "--rcfile"), "{argv:?} not injected");
        assert!(out.iter().any(|a| a == "-i"), "{argv:?}");
    }
}

/// bash refuses a long option after a short one, `bash -i --norc` for example. Asked of a real bash: it reads
/// what to do from its input and ends with that code, or with 2 when it does not like its options.
#[test]
fn bash_accepts_its_options_with_ours() {
    let home = TempDir::new("bashopts");
    install(&home.path).unwrap();
    for argv in [
        &["bash"][..],
        &["bash", "--norc"],
        &["bash", "--noprofile", "--norc"],
        &["bash", "--posix"],
        &["bash", "--login"],
        &["bash", "--norc", "-l"],
        &["bash", "--rcfile", "/dev/null"],
        &["bash", "--norc", "-o", "vi"],
        &["bash", "--norc", "-s", "arg"],
        &["bash", "--norc", "--"],
        &["-bash", "--noediting"],
    ] {
        let argv = s(argv);
        let (out, env) = inject(&home.path, &argv, &|_| None);
        assert_eq!(&out[1..2], ["--rcfile"], "{argv:?}");
        let mut child = Command::new(&out[0])
            .args(&out[1..])
            .envs(env)
            .env("HOME", &home.path)
            .env_remove("ENV")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("bash");
        // A bash that refuses its options may be gone before it is written to.
        let _ = child.stdin.take().unwrap().write_all(b"exit 7\n");
        let done = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&done.stderr);
        assert_eq!(done.status.code(), Some(7), "{argv:?} as {out:?}: {said}");
    }
}
