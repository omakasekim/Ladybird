//! `lb open`: the GUI, the browser URL, or `file[:line[:col]]` in the user's editor via `open_handler`.

use crate::{Ctx, home};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

/// `path:line:col` → (path, line, col). Only trailing all-digit parts count, so `C:x` style names survive.
pub fn parse_location(s: &str) -> (String, Option<u32>, Option<u32>) {
    let parts: Vec<&str> = s.rsplitn(3, ':').collect();
    let num = |p: &str| {
        (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    match parts.as_slice() {
        [c, l, f] if num(c).is_some() && num(l).is_some() && !f.is_empty() => {
            (f.to_string(), num(l), num(c))
        }
        [l, rest @ ..] if num(l).is_some() && !rest.is_empty() => {
            let f = s[..s.len() - l.len() - 1].to_string();
            (f, num(l), None)
        }
        _ => (s.to_string(), None, None),
    }
}

/// Default handler template from $VISUAL / $EDITOR when they name a GUI-capable editor.
pub fn default_handler(editor: Option<&str>) -> String {
    let Some(ed) = editor.map(str::trim).filter(|e| !e.is_empty()) else {
        return "open {file}".into();
    };
    let prog = ed.split_whitespace().next().unwrap_or("");
    let base = prog.rsplit('/').next().unwrap_or(prog);
    match base {
        "code" | "code-insiders" | "cursor" | "windsurf" | "codium" => {
            format!("{prog} -g {{file}}:{{line}}:{{col}}")
        }
        "zed" | "zeditor" => format!("{prog} {{file}}:{{line}}:{{col}}"),
        "subl" | "sublime_text" => format!("{prog} {{file}}:{{line}}:{{col}}"),
        "mate" => format!("{prog} -l {{line}} {{file}}"),
        "idea" | "rustrover" | "clion" | "goland" | "pycharm" | "webstorm" | "fleet" => {
            format!("{prog} --line {{line}} --column {{col}} {{file}}")
        }
        "bbedit" => format!("{prog} +{{line}} {{file}}"),
        _ => "open {file}".into(),
    }
}

/// Split a template on whitespace (simple single/double quotes honoured), then fill placeholders.
pub fn expand(template: &str, file: &str, line: u32, col: u32) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for ch in template.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(ch);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        words.push(cur);
    }
    words
        .into_iter()
        .map(|w| fill(&w, file, line, col))
        .collect()
}

/// Substitute placeholders in one pass, so a file name containing `{line}` stays literal.
fn fill(word: &str, file: &str, line: u32, col: u32) -> String {
    let mut out = String::with_capacity(word.len() + file.len());
    let mut rest = word;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let t = &rest[i..];
        if let Some(r) = t.strip_prefix("{file}") {
            out.push_str(file);
            rest = r;
        } else if let Some(r) = t.strip_prefix("{line}") {
            out.push_str(&line.to_string());
            rest = r;
        } else if let Some(r) = t.strip_prefix("{col}") {
            out.push_str(&col.to_string());
            rest = r;
        } else {
            out.push('{');
            rest = &t[1..];
        }
    }
    out.push_str(rest);
    out
}

fn spawn_detached(argv: &[String]) -> Result<()> {
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| anyhow!("open_handler is empty"))?;
    let mut cmd = Command::new(prog);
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

pub fn open_file(ctx: &Ctx, spec: &str) -> Result<i32> {
    let (file, line, col) = parse_location(spec);
    let path = std::fs::canonicalize(&file).with_context(|| format!("no such file: {file}"))?;
    let path = path.to_string_lossy().into_owned();
    // Setting `open_handler` from the server config when one is running; never start one just for this.
    let configured = match ctx.connect_existing() {
        Ok(Some(mut c)) => c
            .call("config.get", json!({}))
            .ok()
            .and_then(|cfg| {
                cfg.pointer("/settings/open_handler")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .filter(|s| !s.trim().is_empty()),
        _ => None,
    };
    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("EDITOR").ok());
    let template = configured.unwrap_or_else(|| default_handler(editor.as_deref()));
    let argv = expand(&template, &path, line.unwrap_or(1), col.unwrap_or(1));
    spawn_detached(&argv)?;
    ctx.out(
        &json!({ "opened": path, "line": line, "col": col, "command": argv }),
        String::new,
    )?;
    Ok(0)
}

pub fn open_gui(ctx: &Ctx, browser: bool) -> Result<i32> {
    let url = match ctx.remote() {
        Some(r) => {
            let base = r.replacen("ws://", "http://", 1);
            let base = base
                .trim_end_matches('/')
                .trim_end_matches("/ws")
                .to_string();
            match ctx.token() {
                Some(t) => format!("{base}/?token={t}"),
                None => format!("{base}/"),
            }
        }
        None => {
            let home = ctx.home()?;
            drop(home::connect_or_start(&home)?);
            let sf = home::read_server_file(&home)
                .ok_or_else(|| anyhow!("server.json missing in {}", home.display()))?;
            format!("http://127.0.0.1:{}/?token={}", sf.port, sf.token)
        }
    };
    if browser {
        ctx.out(&json!({ "url": url }), || url.clone())?;
        return Ok(0);
    }
    if ctx.remote().is_some() {
        bail!("the GUI connects to remote servers from its sidebar; use --browser for a URL");
    }
    let gui = home::find_sibling("ladybird");
    #[cfg(target_os = "macos")]
    let mut cmd = if gui.is_absolute() {
        Command::new(&gui)
    } else {
        let mut c = Command::new("open");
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
    use super::*;

    #[test]
    fn locations() {
        assert_eq!(
            parse_location("src/main.rs:42:9"),
            ("src/main.rs".into(), Some(42), Some(9))
        );
        assert_eq!(
            parse_location("src/main.rs:42"),
            ("src/main.rs".into(), Some(42), None)
        );
        assert_eq!(
            parse_location("README.md"),
            ("README.md".into(), None, None)
        );
        assert_eq!(parse_location("a:b:3"), ("a:b".into(), Some(3), None));
    }

    #[test]
    fn handlers() {
        assert_eq!(
            default_handler(Some("code --wait")),
            "code -g {file}:{line}:{col}"
        );
        assert_eq!(
            default_handler(Some("/usr/local/bin/zed")),
            "/usr/local/bin/zed {file}:{line}:{col}"
        );
        assert_eq!(default_handler(Some("vim")), "open {file}");
        assert_eq!(default_handler(None), "open {file}");
    }

    #[test]
    fn expansion() {
        assert_eq!(
            expand("code -g {file}:{line}:{col}", "/a b/c.rs", 4, 2),
            vec!["code", "-g", "/a b/c.rs:4:2"]
        );
        assert_eq!(
            expand("'my editor' +{line} {file}", "/x", 7, 1),
            vec!["my editor", "+7", "/x"]
        );
    }
}

#[cfg(test)]
mod security_tests {
    use super::expand;

    #[test]
    fn file_names_are_one_literal_argument() {
        let v = expand(
            "code -g {file}:{line}:{col}",
            "/tmp/a {line} $(rm -rf ~);x",
            3,
            4,
        );
        assert_eq!(v, ["code", "-g", "/tmp/a {line} $(rm -rf ~);x:3:4"]);
        let v = expand("open {file}", "/tmp/{col}{file}", 1, 1);
        assert_eq!(v, ["open", "/tmp/{col}{file}"]);
    }
}
