//! `lb open`: the GUI, the browser URL, or `file[:line[:col]]` in the user's editor via
//! `open_handler`. Files and URLs follow the GUI's policy: both use `lb_common::open`.

use crate::{Ctx, home};
use anyhow::{Context, Result, anyhow, bail};
use lb_common::open::{self as policy, UrlAction};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

fn spawn_detached(argv: &[String]) -> Result<()> {
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| anyhow!("open_handler is empty"))?;
    let mut cmd = lb_common::program::command(prog);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut cmd,
        0x0000_0008 | 0x0000_0200, // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    );
    cmd.spawn().with_context(|| format!("running {prog}"))?;
    Ok(())
}

/// `lb open FILE[:LINE[:COL]]` or `lb open URL`, with the same rules as a click in the GUI.
pub fn open_file(ctx: &Ctx, spec: &str) -> Result<i32> {
    if names_a_url(spec) {
        match policy::url_action(spec) {
            UrlAction::Open(url) => {
                let argv = policy::url_opener_argv(&url);
                spawn_detached(&argv)?;
                ctx.out(&json!({ "opened": url, "command": argv }), String::new)?;
                return Ok(0);
            }
            UrlAction::File(path) => return open_path(ctx, &path, None, None),
            UrlAction::Copy(u) => {
                bail!("refusing to open {u:?}: only http, https, mailto and file URLs open")
            }
        }
    }
    let (file, line, col) = policy::split_location(spec);
    open_path(ctx, file, line, col)
}

/// Only an explicit scheme (`x://`, `mailto:`) makes the argument a URL, so `main.rs:42` or
/// `notes.md:7` (which the GUI's bare `host:port` rule would read as http) stay files.
fn names_a_url(spec: &str) -> bool {
    let s = spec.trim();
    s.contains("://")
        || s.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("mailto:"))
}

fn open_path(ctx: &Ctx, file: &str, line: Option<u32>, col: Option<u32>) -> Result<i32> {
    let path = std::fs::canonicalize(file).with_context(|| format!("no such file: {file}"))?;
    let path = path.to_string_lossy().into_owned();
    // Setting `open_handler` from the server config when one is running; never start one just for this.
    let configured = match ctx.connect_existing() {
        Ok(Some(mut c)) => c.call("config.get", json!({})).ok().and_then(|cfg| {
            cfg.pointer("/settings/open_handler")
                .and_then(Value::as_str)
                .map(str::to_string)
        }),
        _ => None,
    };
    let env = |k: &str| std::env::var(k).ok();
    let template = policy::handler_template(
        configured.as_deref(),
        env("VISUAL").as_deref(),
        env("EDITOR").as_deref(),
    );
    let (is_dir, exec) = policy::file_kind(&path);
    let argv = policy::file_argv(&template, &path, line, col, is_dir, exec)
        .ok_or_else(|| anyhow!("open_handler is empty"))?;
    spawn_detached(&argv)?;
    ctx.out(
        &json!({ "opened": path, "line": line, "col": col, "command": argv }),
        String::new,
    )?;
    Ok(0)
}

pub fn open_gui(ctx: &Ctx, browser: bool) -> Result<i32> {
    // The token goes in the fragment: a browser never sends it, so it is in no log or Referer.
    let url = match ctx.remote() {
        Some(_) => {
            let base = crate::share::web_base(ctx, None, "", 0);
            match ctx.token() {
                Some(t) => format!("{base}/app/#token={t}"),
                None => format!("{base}/app/"),
            }
        }
        None => {
            let home = ctx.home()?;
            // A server that is starting takes connections before it has written server.json;
            // it answers after.
            home::connect_or_start(&home)?.call("server.info", json!({}))?;
            let sf = home::read_server_file(&home)
                .ok_or_else(|| anyhow!("server.json missing in {}", home.display()))?;
            format!("http://127.0.0.1:{}/app/#token={}", sf.port, sf.token)
        }
    };
    if browser {
        ctx.out(&json!({ "url": url }), || url.clone())?;
        return Ok(0);
    }
    if ctx.remote().is_some() {
        bail!("add a remote server to the GUI in Settings > Servers; use --browser for a URL");
    }
    let gui = home::find_sibling("ladybird");
    #[cfg(target_os = "macos")]
    let mut cmd = if gui.is_file() {
        Command::new(&gui)
    } else {
        let mut c = Command::new("/usr/bin/open");
        c.args(["-b", "dev.ladybird.app"]);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = Command::new(&gui);
    if let Some(h) = ctx.home_flag() {
        cmd.env("LADYBIRD_HOME", h);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        &mut cmd,
        0x0000_0008 | 0x0000_0200, // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    );
    cmd.spawn().context("launching the Ladybird GUI")?;
    let v = json!({ "opened": "gui" });
    ctx.out(&v, String::new)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::names_a_url;
    use lb_common::open::{UrlAction, url_action};

    #[test]
    fn only_explicit_schemes_are_urls() {
        for u in [
            "https://a.b",
            "file:///x",
            "MAILTO:me@x.y",
            "javascript://x",
        ] {
            assert!(names_a_url(u), "{u}");
        }
        for f in [
            "main.rs:42",
            "notes.md:7:2",
            "example.com:443",
            "a b",
            "-x",
            "www.a.b",
        ] {
            assert!(!names_a_url(f), "{f}");
        }
    }

    /// What `open_file` does with a spec before touching the file system.
    #[test]
    fn urls_follow_the_gui_policy() {
        assert_eq!(
            url_action("https://a.b"),
            UrlAction::Open("https://a.b".into())
        );
        assert_eq!(
            url_action("file:///tmp/x"),
            UrlAction::File("/tmp/x".into())
        );
        for bad in ["javascript:alert(1)", "vscode://x", "smb://h/s", "ssh://h"] {
            assert!(matches!(url_action(bad), UrlAction::Copy(_)), "{bad}");
        }
    }
}
