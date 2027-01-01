//! `lb history` (the server's command history over OSC 133 blocks) and `lb search` (regex over
//! the live scrollback of every pane on every connected server).

use crate::Ctx;
use crate::conn::Conn;
use crate::text::clean_value;
use anyhow::{Result, anyhow, bail};
use clap::Args;
use lb_remote::registry::{Registry, Transport};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Args, Debug)]
pub struct HistoryArgs {
    /// Search terms (all must appear, case-insensitive substring); a regex with --regex.
    pub query: Vec<String>,
    /// Treat the query as a regular expression.
    #[arg(long)]
    pub regex: bool,
    /// Also match the stored output (first and last lines of each command) and print it.
    #[arg(long, short = 'o')]
    pub output: bool,
    /// Only commands run in this directory.
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<String>,
    /// Only commands run in the current directory.
    #[arg(long, conflicts_with = "cwd")]
    pub here: bool,
    /// With --cwd/--here: include subdirectories.
    #[arg(long, short = 'r')]
    pub under: bool,
    /// Only this exit code.
    #[arg(long, value_name = "N", allow_negative_numbers = true)]
    pub exit: Option<i64>,
    /// Only failed commands (non-zero exit).
    #[arg(long, conflicts_with = "exit")]
    pub failed: bool,
    /// Only commands run on this host.
    #[arg(long)]
    pub host: Option<String>,
    /// Only commands run in this pane (p3).
    #[arg(long)]
    pub pane: Option<String>,
    /// Only commands run in this session (name).
    #[arg(long)]
    pub session: Option<String>,
    /// Newer than: 30m, 2h, 7d, 1w, or unix seconds.
    #[arg(long, value_name = "WHEN")]
    pub since: Option<String>,
    /// Older than: same forms as --since.
    #[arg(long, value_name = "WHEN")]
    pub until: Option<String>,
    /// Most entries to print.
    #[arg(long, short = 'n', default_value_t = 50)]
    pub limit: usize,
    /// One line per distinct command (its latest run).
    #[arg(long, short = 'u')]
    pub unique: bool,
    /// Print one entry with its output.
    #[arg(long, value_name = "ID", conflicts_with_all = ["rerun", "delete"])]
    pub show: Option<i64>,
    /// Run an entry again in a new pane, in its directory.
    #[arg(long, value_name = "ID", conflicts_with = "delete")]
    pub rerun: Option<i64>,
    /// With --rerun: split this pane (default: a new tab).
    #[arg(long, value_name = "PANE")]
    pub target: Option<String>,
    /// With --rerun --target: split direction (right, below, left, above).
    #[arg(long, value_name = "DIR", default_value = "right")]
    pub split: String,
    /// Delete one entry.
    #[arg(long, value_name = "ID")]
    pub delete: Option<i64>,
    /// Store size and counts.
    #[arg(long)]
    pub stats: bool,
    /// Apply retention now.
    #[arg(long)]
    pub prune: bool,
    /// Never store output for this pane (on/off; default: this pane, toggled).
    #[arg(long, value_name = "on|off", num_args = 0..=1, default_missing_value = "toggle")]
    pub private: Option<String>,
}

#[derive(Args, Debug)]
pub struct SearchArgs {
    /// Regular expression (Rust syntax; case-insensitive unless --case).
    pub pattern: String,
    /// Case-sensitive.
    #[arg(long, short = 'c')]
    pub case: bool,
    /// The pattern is plain text, not a regex.
    #[arg(long, short = 'F')]
    pub literal: bool,
    /// Only this pane (repeatable).
    #[arg(long, value_name = "PANE")]
    pub pane: Vec<String>,
    /// Only this session.
    #[arg(long)]
    pub session: Option<String>,
    /// Most matches per server.
    #[arg(long, short = 'n', default_value_t = 200)]
    pub limit: usize,
    /// Only the local server (or --server), not every connected server.
    #[arg(long)]
    pub local: bool,
    /// Focus match N (1 = first) and scroll the GUI to its line.
    #[arg(long, value_name = "N")]
    pub jump: Option<usize>,
}

pub fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// `30m`, `2h`, `7d`, `1w`, `45s` (ago) or plain unix seconds.
pub fn parse_when(s: &str, now: f64) -> Result<f64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<f64>() {
        return Ok(n);
    }
    let (num, unit) = s.split_at(s.find(|c: char| c.is_alphabetic()).unwrap_or(s.len()));
    let n: f64 = num
        .trim()
        .parse()
        .map_err(|_| anyhow!("bad time {s:?}: use 30m, 2h, 7d, 1w or unix seconds"))?;
    let mult = match unit {
        "s" | "sec" => 1.0,
        "m" | "min" => 60.0,
        "h" | "hr" => 3600.0,
        "d" | "day" | "days" => 86400.0,
        "w" | "week" | "weeks" => 7.0 * 86400.0,
        _ => bail!("bad time unit {unit:?}: use s, m, h, d or w"),
    };
    Ok(now - n * mult)
}

pub fn ago(ms: i64, now: f64) -> String {
    let d = (now - ms as f64 / 1000.0).max(0.0) as u64;
    match d {
        0..=59 => format!("{d}s ago"),
        60..=3599 => format!("{}m ago", d / 60),
        3600..=86399 => format!("{}h ago", d / 3600),
        _ => format!("{}d ago", d / 86400),
    }
}

fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && (path == h || path.starts_with(&format!("{h}/"))) => {
            format!("~{}", &path[h.len()..])
        }
        _ => path.to_string(),
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The current directory as the shell names it. Commands are recorded under `$PWD`, which keeps the
/// symlinks one came through; the server looks for the real path as well, but cannot guess the other
/// way round. `$PWD` counts only while it is this directory.
fn shell_dir(pwd: Option<std::ffi::OsString>, real: PathBuf) -> PathBuf {
    match pwd.map(PathBuf::from) {
        Some(p) if p.is_absolute() && p.canonicalize().ok() == real.canonicalize().ok() => p,
        _ => real,
    }
}

/// `dir` seen from `here`, with `.` and `..` taken out as `cd` does.
fn join_dir(here: &Path, dir: &str) -> PathBuf {
    let mut out = here.to_path_buf();
    for c in Path::new(dir).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// `history.search` params from the flags.
pub fn search_params(a: &HistoryArgs, now: f64) -> Result<Value> {
    let mut p = json!({ "limit": a.limit, "unique": a.unique, "regex": a.regex, "output": a.output, "under": a.under, "failed": a.failed });
    let o = p
        .as_object_mut()
        .ok_or_else(|| anyhow!("internal: the search is not an object"))?;
    if !a.query.is_empty() {
        o.insert("query".into(), json!(a.query.join(" ")));
    }
    let asked = if a.here { Some(".") } else { a.cwd.as_deref() };
    let cwd = match asked {
        Some(d) if !Path::new(d).is_absolute() => {
            let here = shell_dir(std::env::var_os("PWD"), std::env::current_dir()?);
            Some(join_dir(&here, d).to_string_lossy().into_owned())
        }
        d => d.map(str::to_owned),
    };
    for (k, v) in [
        ("cwd", cwd),
        ("host", a.host.clone()),
        ("pane", a.pane.clone()),
        ("session", a.session.clone()),
    ] {
        if let Some(v) = v {
            o.insert(k.into(), json!(v));
        }
    }
    if let Some(e) = a.exit {
        o.insert("exit".into(), json!(e));
    }
    if let Some(w) = &a.since {
        o.insert("since".into(), json!(parse_when(w, now)?));
    }
    if let Some(w) = &a.until {
        o.insert("until".into(), json!(parse_when(w, now)?));
    }
    Ok(p)
}

/// Human table, oldest of the page first so the newest ends up next to the prompt.
pub fn render(entries: &[Value], now: f64, output: bool) -> String {
    let mut out = String::new();
    for e in entries.iter().rev() {
        let exit = match e.get("exit").and_then(Value::as_i64) {
            Some(0) => "  ".to_string(),
            Some(c) => format!("✗{c}"),
            None => "? ".to_string(),
        };
        let cmd = s(e, "command").replace('\n', " ⏎ ");
        out.push_str(&format!(
            "{:>6}  {:>7}  {:<4} {:<24}  {}\n",
            e.get("id").and_then(Value::as_i64).unwrap_or(0),
            e.get("start")
                .and_then(Value::as_i64)
                .map(|t| ago(t, now))
                .unwrap_or_default(),
            exit,
            clip_left(&tilde(s(e, "cwd")), 24),
            cmd
        ));
        if output {
            for k in ["output_head", "output_tail"] {
                let t = s(e, k);
                if !t.is_empty() {
                    if k == "output_tail" {
                        out.push_str("        …\n");
                    }
                    for l in t.lines() {
                        out.push_str("        │ ");
                        out.push_str(l);
                        out.push('\n');
                    }
                }
            }
        }
    }
    out
}

fn clip_left(s: &str, n: usize) -> String {
    let c = s.chars().count();
    if c <= n {
        return s.to_string();
    }
    let tail: String = s.chars().skip(c - (n - 1)).collect();
    format!("…{tail}")
}

/// The clock of the computer whose history it is, in seconds: that of an answer (milliseconds), or of
/// this computer when a server from before 1.0 does not say.
pub fn clock_of(answer: &Value) -> f64 {
    answer["now"].as_f64().map_or_else(now_s, |ms| ms / 1000.0)
}

/// The same before anything was asked: "two hours ago" is about the clock of that computer.
pub fn clock_there(conn: &mut Conn) -> Result<f64> {
    let st = conn.call("state.get", json!({}))?;
    Ok(st["now"].as_f64().unwrap_or_else(now_s))
}

pub fn history(ctx: &Ctx, a: HistoryArgs) -> Result<i32> {
    let mut conn = ctx.connect()?;
    if a.stats {
        let v = conn.call("history.stats", json!({}))?;
        ctx.out(&v, || {
            format!(
                "{} entries, {:.1} MB in {} (dropped {})",
                v["count"],
                v["file_bytes"].as_f64().unwrap_or(0.0) / 1e6,
                s(&v, "path"),
                v["dropped"]
            )
        })?;
        return Ok(0);
    }
    if a.prune {
        let v = conn.call("history.prune", json!({}))?;
        ctx.out(&v, || format!("pruned {}", v["deleted"]))?;
        return Ok(0);
    }
    if let Some(mode) = &a.private {
        let target = crate::target_or_env(a.pane.clone())?;
        let mut p = json!({ "target": target });
        match mode.as_str() {
            "on" | "true" | "1" => p["on"] = json!(true),
            "off" | "false" | "0" => p["on"] = json!(false),
            "toggle" => {}
            m => bail!("--private takes on or off, not {m:?}"),
        }
        let v = conn.call("history.private", p)?;
        ctx.out(&v, || {
            format!(
                "{}: output {}",
                s(&v, "pane"),
                if v["private"] == true {
                    "not recorded (private)"
                } else {
                    "recorded"
                }
            )
        })?;
        return Ok(0);
    }
    if let Some(id) = a.delete {
        let v = conn.call("history.delete", json!({ "id": id }))?;
        ctx.out(&v, || format!("deleted {}", v["deleted"]))?;
        return Ok(0);
    }
    if let Some(id) = a.show {
        let v = clean_value(&conn.call("history.get", json!({ "id": id }))?);
        let now = clock_of(&v);
        ctx.out(&v, || {
            let e = &v["entry"];
            let mut o = format!(
                "{}\n  cwd {}  exit {}  {}  {} ms  {} {} on {}{}\n",
                s(e, "command"),
                tilde(s(e, "cwd")),
                e["exit"],
                e.get("start")
                    .and_then(Value::as_i64)
                    .map(|t| ago(t, now))
                    .unwrap_or_default(),
                e["duration_ms"],
                s(e, "session"),
                s(e, "pane"),
                s(e, "host"),
                match s(e, "branch") {
                    "" => String::new(),
                    b => format!("  branch {b}"),
                }
            );
            o.push_str(s(e, "output_head"));
            if !s(e, "output_tail").is_empty() {
                o.push_str(&format!(
                    "\n… ({} lines)\n",
                    e["output_lines"].as_i64().unwrap_or(0)
                ));
                o.push_str(s(e, "output_tail"));
            }
            o
        })?;
        return Ok(0);
    }
    if let Some(id) = a.rerun {
        let e = conn.call("history.get", json!({ "id": id }))?["entry"].clone();
        let cmd = s(&e, "command").to_string();
        let cwd = e.get("cwd").and_then(Value::as_str).map(String::from);
        let v = rerun(&mut conn, &cmd, cwd, a.target.clone(), &a.split)?;
        ctx.out(&v, || format!("{} {}", s(&v["pane"], "id"), cmd))?;
        return Ok(0);
    }
    let now = if a.since.is_some() || a.until.is_some() {
        clock_there(&mut conn)?
    } else {
        now_s()
    };
    let v = clean_value(&conn.call("history.search", search_params(&a, now)?)?);
    let now = clock_of(&v);
    let entries = v["entries"].as_array().cloned().unwrap_or_default();
    ctx.out(&v, || render(&entries, now, a.output))?;
    Ok(if entries.is_empty() { 1 } else { 0 })
}

/// Only printable text reaches the new shell, so a stored command cannot inject control keys.
pub fn safe_command(cmd: &str) -> Result<String> {
    let c: String = cmd
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    let c = c.trim().to_string();
    if c.is_empty() {
        bail!("empty command");
    }
    Ok(c)
}

/// New pane (a tab, or a split of `target`) in `cwd`; once its shell prompt is up, type the
/// command and Enter. Multi-line commands go in as one bracketed paste.
fn rerun(
    conn: &mut Conn,
    cmd: &str,
    cwd: Option<String>,
    target: Option<String>,
    split: &str,
) -> Result<Value> {
    let cmd = safe_command(cmd)?;
    let mut p = json!({});
    if let Some(c) = cwd.filter(|c| Path::new(c).is_dir()) {
        p["cwd"] = json!(c);
    }
    let r = match target {
        Some(t) => {
            p["target"] = json!(t);
            p["direction"] = json!(split);
            conn.call("pane.split", p)?
        }
        None => conn.call("tab.create", p)?,
    };
    let id = r["pane"]["id"]
        .as_str()
        .ok_or_else(|| anyhow!("no pane in reply"))?
        .to_string();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        let b = conn.call("pane.blocks", json!({ "target": id }))?;
        if b["blocks"].as_array().is_some_and(|v| !v.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let data = if cmd.contains('\n') {
        format!("\x1b[200~{cmd}\x1b[201~\r")
    } else {
        format!("{cmd}\r")
    };
    conn.call("pane.input", json!({ "target": id, "data": data }))?;
    Ok(r)
}

/// Servers to search: the selected one, or the local server plus every registered server that
/// is connected (SSH control socket up, or a ws:// entry that answers).
fn targets(ctx: &Ctx, local_only: bool) -> Result<Vec<(String, Result<Conn>)>> {
    if local_only || ctx.remote().is_some() {
        let name = ctx.remote().unwrap_or_else(|| "local".into());
        return Ok(vec![(name, ctx.connect())]);
    }
    let mut v: Vec<(String, Result<Conn>)> = Vec::new();
    if let Some(c) = ctx.connect_existing()? {
        v.push(("local".into(), Ok(c)));
    }
    let reg = Registry::load(&ctx.home()?).unwrap_or_default();
    for e in &reg.servers {
        match &e.transport {
            Transport::Ssh { socket, .. } => {
                if let Ok(c) = Conn::unix(Path::new(socket)) {
                    v.push((e.name.clone(), Ok(c)));
                }
            }
            Transport::Ws { .. } => {
                v.push((e.name.clone(), crate::connect::connect_remote(ctx, &e.name)));
            }
        }
    }
    if v.is_empty() {
        v.push(("local".into(), ctx.connect()));
    }
    Ok(v)
}

pub fn search(ctx: &Ctx, a: SearchArgs) -> Result<i32> {
    let mut p = json!({ "pattern": a.pattern, "case_sensitive": a.case, "literal": a.literal, "limit": a.limit });
    if !a.pane.is_empty() {
        p["panes"] = json!(a.pane);
    }
    if let Some(sn) = &a.session {
        p["session"] = json!(sn);
    }
    let servers = targets(ctx, a.local || !a.pane.is_empty())?;
    let many = servers.len() > 1;
    let mut all = Vec::new();
    let mut results = Vec::new();
    let mut conns = Vec::new();
    for (name, c) in servers {
        let mut c = match c {
            Ok(c) => c,
            Err(e) => {
                eprintln!("lb: {name}: {e:#}");
                continue;
            }
        };
        match c.call("search.scrollback", p.clone()) {
            Ok(r) => {
                let r = clean_value(&r);
                for m in r["matches"].as_array().into_iter().flatten() {
                    all.push((name.clone(), m.clone(), conns.len()));
                }
                results.push(json!({ "server": name, "result": r }));
                conns.push(c);
            }
            Err(e) => eprintln!("lb: {name}: {e:#}"),
        }
    }
    if let Some(n) = a.jump {
        let (name, m, ci) = all
            .get(n.saturating_sub(1))
            .ok_or_else(|| anyhow!("no match {n} ({} found)", all.len()))?;
        let r = conns[*ci].call(
            "pane.reveal",
            json!({ "target": s(m, "pane"), "line": m["line"] }),
        )?;
        ctx.out(&json!({ "server": name, "reveal": r }), || {
            format!("{name}:{}:{}", s(m, "pane"), m["line"])
        })?;
        return Ok(0);
    }
    let v = json!({ "servers": results });
    ctx.out(&v, || {
        let mut o = String::new();
        for (i, (name, m, _)) in all.iter().enumerate() {
            let prefix = if many {
                format!("{name}:")
            } else {
                String::new()
            };
            o.push_str(&format!(
                "{:>3} {prefix}{}:{}:{}: {}\n",
                i + 1,
                s(m, "pane"),
                m["line"],
                m["col"].as_u64().unwrap_or(0) + 1,
                s(m, "text")
            ));
        }
        o
    })?;
    Ok(if all.is_empty() { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Commands are recorded under the path the shell shows, which may lead through a symlink.
    #[test]
    #[cfg(unix)]
    fn here_is_the_directory_the_shell_shows() {
        let t = lb_common::testdir::TestDir::new("here");
        let real = t.join("real").join("sub");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(t.join("real"), t.join("link")).unwrap();
        let link = t.join("link").join("sub");
        assert_eq!(shell_dir(Some(link.clone().into()), real.clone()), link);
        // Not set, left over from another directory, or not a full path.
        for pwd in [None, Some(t.join("link").into()), Some("sub".into())] {
            assert_eq!(shell_dir(pwd, real.clone()), real);
        }
        assert_eq!(join_dir(&link, "."), link);
        assert_eq!(join_dir(&link, "../other"), t.join("link").join("other"));
    }

    /// The ages are on the clock of the computer that says when it was.
    #[test]
    fn ages_go_by_the_clock_of_the_answer() {
        let v = json!({ "now": 7_200_000, "entries": [{ "id": 1, "start": 3_600_000, "command": "ls" }] });
        let entries = v["entries"].as_array().unwrap();
        assert!(render(entries, clock_of(&v), false).contains("1h ago"));
        assert!((clock_of(&json!({})) - now_s()).abs() < 5.0);
    }

    #[test]
    fn when_and_ago() {
        let now = 1_000_000.0;
        assert_eq!(parse_when("2h", now).unwrap(), now - 7200.0);
        assert_eq!(parse_when("30m", now).unwrap(), now - 1800.0);
        assert_eq!(parse_when("1w", now).unwrap(), now - 604800.0);
        assert_eq!(parse_when("12345", now).unwrap(), 12345.0);
        assert!(parse_when("2y", now).is_err());
        assert!(parse_when("xh", now).is_err());
        assert_eq!(ago(999_000_000 - 1000 * 3600 * 3, 999_000.0), "3h ago");
        assert_eq!(ago(999_000_000, 999_010.0), "10s ago");
    }

    #[test]
    fn safe_command_strips_controls() {
        assert_eq!(safe_command(" ls\x1b[31m -la\x07 ").unwrap(), "ls[31m -la");
        assert_eq!(safe_command("a\nb").unwrap(), "a\nb");
        assert!(safe_command("\x03\x04").is_err());
    }

    #[test]
    fn render_rows() {
        let e = vec![
            json!({"id": 2, "command": "b\nc", "cwd": "/x", "exit": 1, "start": 0}),
            json!({"id": 1, "command": "a", "cwd": "/x", "exit": 0, "start": 0, "output_head": "out"}),
        ];
        let r = render(&e, 10.0, true);
        let lines: Vec<&str> = r.lines().collect();
        assert!(lines[0].contains(" a"), "{r}");
        assert!(lines[1].contains("│ out"), "{r}");
        assert!(lines[2].contains("✗1") && lines[2].contains("b ⏎ c"), "{r}");
    }
}
