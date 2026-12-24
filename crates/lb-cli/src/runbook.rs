//! `lb runbook`: run a Markdown file's shell blocks as a checklist (v0.5, runbooks).
//!
//! Parsing, variables, step scripts and the sidecar format live in `lb_common::runbook` (shared
//! with the GUI panel). This module is the runner:
//! - **pane mode** (default): the steps run one at a time in a dedicated shell pane
//!   (`runbook-<name>`). Each step is typed there as ` <shell> -e <script>`; the runner waits for
//!   the OSC 133 block of that command to end and records its exit code and duration.
//! - **inline mode** (`--inline`, used by `lb plan` runbook tasks): each step is a child process
//!   of this command, with the terminal as its stdio.
//!
//! A runbook is someone else's code when it comes with a repo, so it goes through the same
//! trust-on-first-use store as `.ladybird.lua` (`$LADYBIRD_HOME/trusted.json`): an untrusted or
//! changed file shows its commands and runs only after a yes typed at a terminal.

use crate::Ctx;
use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use lb_common::runbook::{
    self as rb, Runbook, Sidecar, StepResult, StepState, fallback_sidecar_path, sidecar_path,
};
use lb_config::trust::{self, TrustStatus};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Exit code when the runbook is not trusted and nobody could be asked.
pub const EXIT_UNTRUSTED: i32 = 3;
const POLL: Duration = Duration::from_millis(100);
/// How long a new pane's shell gets to show its first prompt.
const SHELL_READY: Duration = Duration::from_secs(20);
const MAX_RECENT: usize = 50;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct RunbookArgs {
    #[command(subcommand)]
    pub cmd: Option<RunbookCmd>,
    /// The Markdown runbook.
    pub file: Option<PathBuf>,
    #[command(flatten)]
    pub run: RunOpts,
}

#[derive(Args, Default, Clone)]
pub struct RunOpts {
    /// List the steps (and the variables they need) without running anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Start at this step (number or name). Earlier results are kept from the last run.
    #[arg(long, value_name = "STEP")]
    pub from: Option<String>,
    /// Continue where the last run stopped (the first step that is not ok).
    #[arg(long, conflicts_with = "from")]
    pub resume: bool,
    /// Run the remaining steps after a failure.
    #[arg(long)]
    pub keep_going: bool,
    /// A variable value, `NAME=VALUE` (repeatable). Missing ones are asked for.
    #[arg(long = "var", value_name = "NAME=VALUE")]
    pub vars: Vec<String>,
    /// Ask before every step (Enter runs it, s skips, q stops).
    #[arg(long)]
    pub step: bool,
    /// Run the steps as child processes of this command instead of in a pane.
    #[arg(long)]
    pub inline: bool,
    /// The shell of the runbook pane, and of `console` blocks (default: $SHELL).
    #[arg(long, value_name = "SHELL")]
    pub shell: Option<String>,
    /// Label of the runbook pane (default: runbook-<file name>). An existing pane with this
    /// label is reused.
    #[arg(long)]
    pub label: Option<String>,
    /// Run only if the file still has this SHA-256 (it was shown to the user and approved,
    /// e.g. by `lb plan`).
    #[arg(long, value_name = "HEX", hide = true)]
    pub expect_sha256: Option<String>,
}

#[derive(Subcommand)]
pub enum RunbookCmd {
    /// Results of the last run (default: the most recent runbook).
    Status { file: Option<PathBuf> },
    /// Show a runbook's commands and trust it (asks, unless --yes).
    Trust {
        file: PathBuf,
        #[arg(long)]
        yes: bool,
    },
    /// Forget a runbook's trust.
    Forget { file: PathBuf },
    /// Recently run runbooks.
    #[command(alias = "list")]
    Ls,
}

pub fn run(ctx: &Ctx, a: RunbookArgs) -> Result<i32> {
    match a.cmd {
        Some(RunbookCmd::Status { file }) => status(ctx, file),
        Some(RunbookCmd::Trust { file, yes }) => trust_cmd(ctx, &file, yes),
        Some(RunbookCmd::Forget { file }) => {
            let had = trust::forget(&ctx.home()?, &file).map_err(|e| anyhow!(e))?;
            ctx.out(&json!({ "forgotten": had }), || {
                if had { "forgotten" } else { "was not trusted" }.into()
            })?;
            Ok(0)
        }
        Some(RunbookCmd::Ls) => ls(ctx),
        None => {
            let file = a.file.ok_or_else(|| {
                anyhow!("usage: lb runbook FILE.md (or status, trust, forget, ls)")
            })?;
            run_file(ctx, &file, a.run)
        }
    }
}

// ------------------------------------------------------------------ loading

pub(crate) struct Loaded {
    pub path: PathBuf,
    pub sha256: String,
    pub status: TrustStatus,
    pub rb: Runbook,
}

pub(crate) fn load(home: &Path, file: &Path) -> Result<Loaded> {
    let f = trust::read(home, file).map_err(|e| anyhow!(e))?;
    let rb = rb::parse(&f.source)
        .map_err(|e| anyhow!("{}:{}: {}", f.path.display(), e.line, e.message))?;
    Ok(Loaded {
        path: f.path,
        sha256: f.sha256,
        status: f.status,
        rb,
    })
}

fn now_f() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn stdin_tty() -> bool {
    std::io::stdin().is_terminal()
}

/// The commands of every step, for a trust decision. The file is somebody else's: control and
/// bidi characters are shown, never sent to the terminal, or a script could erase its own lines
/// from the review.
pub(crate) fn review_text(l: &Loaded) -> String {
    let raw = review_raw(l);
    let mut out = String::with_capacity(raw.len());
    for line in raw.split('\n') {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&crate::review::sanitize_line(line));
    }
    out
}

fn review_raw(l: &Loaded) -> String {
    let mut s = format!(
        "{} ({} steps, sha256 {})\n",
        l.path.display(),
        l.rb.steps.len(),
        &l.sha256[..12]
    );
    for st in &l.rb.steps {
        let mut attrs = Vec::new();
        if let Some(c) = &st.cwd {
            attrs.push(format!("cwd={c}"));
        }
        for (k, v) in &st.env {
            attrs.push(format!("env={k}={v}"));
        }
        if let Some(t) = st.timeout {
            attrs.push(format!("timeout={t}s"));
        }
        if st.expect_exit != [0] {
            let codes: Vec<String> = st.expect_exit.iter().map(i32::to_string).collect();
            attrs.push(format!("expect_exit={}", codes.join(",")));
        }
        if st.confirm {
            attrs.push("confirm".into());
        }
        if st.skip {
            attrs.push("skip".into());
        }
        s.push_str(&format!(
            "\n[{}] {} ({}, line {}){}\n",
            st.index,
            st.name,
            st.lang.as_str(),
            st.line,
            if attrs.is_empty() {
                String::new()
            } else {
                format!(" {}", attrs.join(" "))
            }
        ));
        for line in st.script.lines() {
            s.push_str("    ");
            s.push_str(line);
            s.push('\n');
        }
    }
    s
}

fn read_answer() -> Result<String> {
    let mut l = String::new();
    std::io::stdin().lock().read_line(&mut l)?;
    Ok(l.trim().to_string())
}

/// Trust gate. Ok(()) means: run these bytes.
fn gate(home: &Path, l: &Loaded, expect: Option<&str>) -> Result<()> {
    if let Some(h) = expect {
        if h.eq_ignore_ascii_case(&l.sha256) {
            return Ok(());
        }
        bail!(
            "{} changed since it was approved (sha256 {} now)",
            l.path.display(),
            &l.sha256[..12]
        );
    }
    if l.status == TrustStatus::Trusted {
        return Ok(());
    }
    let why = if l.status == TrustStatus::Changed {
        "changed since you trusted it"
    } else {
        "not trusted yet"
    };
    if !stdin_tty() {
        eprintln!("{}", review_text(l));
        eprintln!(
            "lb: this runbook is {why}; review it and run `lb runbook trust {}`",
            l.path.display()
        );
        std::process::exit(EXIT_UNTRUSTED);
    }
    eprintln!("{}", review_text(l));
    eprint!("This runbook is {why}. [t]rust and run, run [o]nce, or don't run [N]: ");
    let _ = std::io::stderr().flush();
    match read_answer()?.to_ascii_lowercase().as_str() {
        "t" | "trust" => {
            trust::allow(home, &l.path, &l.sha256).map_err(|e| anyhow!(e))?;
            Ok(())
        }
        "o" | "once" => Ok(()),
        _ => {
            eprintln!("not run");
            std::process::exit(EXIT_UNTRUSTED);
        }
    }
}

fn trust_cmd(ctx: &Ctx, file: &Path, yes: bool) -> Result<i32> {
    let home = ctx.home()?;
    let l = load(&home, file)?;
    if l.status == TrustStatus::Trusted {
        ctx.out(
            &json!({ "path": l.path, "sha256": l.sha256, "status": "trusted" }),
            || "already trusted".into(),
        )?;
        return Ok(0);
    }
    if !yes {
        if !stdin_tty() {
            eprintln!("{}", review_text(&l));
            bail!("pass --yes to trust it without a terminal");
        }
        eprintln!("{}", review_text(&l));
        eprint!("Trust this runbook? [y/N]: ");
        let _ = std::io::stderr().flush();
        if !matches!(read_answer()?.to_ascii_lowercase().as_str(), "y" | "yes") {
            eprintln!("not trusted");
            return Ok(1);
        }
    }
    trust::allow(&home, &l.path, &l.sha256).map_err(|e| anyhow!(e))?;
    ctx.out(
        &json!({ "path": l.path, "sha256": l.sha256, "status": "trusted" }),
        || format!("trusted {} ({})", l.path.display(), &l.sha256[..12]),
    )?;
    Ok(0)
}

// ------------------------------------------------------------------ variables

#[cfg(unix)]
struct NoEcho {
    orig: rustix::termios::Termios,
}

#[cfg(unix)]
impl NoEcho {
    fn new() -> Option<NoEcho> {
        use rustix::termios::{self, LocalModes, OptionalActions};
        use std::os::fd::AsFd;
        let fd = std::io::stdin();
        let orig = termios::tcgetattr(fd.as_fd()).ok()?;
        let mut t = orig.clone();
        t.local_modes.remove(LocalModes::ECHO);
        termios::tcsetattr(fd.as_fd(), OptionalActions::Flush, &t).ok()?;
        Some(NoEcho { orig })
    }
}

#[cfg(unix)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        use std::os::fd::AsFd;
        let _ = rustix::termios::tcsetattr(
            std::io::stdin().as_fd(),
            rustix::termios::OptionalActions::Flush,
            &self.orig,
        );
    }
}

fn ask_var(name: &str) -> Result<String> {
    let secret = rb::is_secret(name);
    eprint!("{name}{}: ", if secret { " (hidden)" } else { "" });
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    let guard = if secret { NoEcho::new() } else { None };
    let v = {
        let mut l = String::new();
        std::io::stdin().lock().read_line(&mut l)?;
        l.trim_end_matches(['\r', '\n']).to_string()
    };
    #[cfg(unix)]
    if guard.is_some() {
        drop(guard);
        eprintln!();
    }
    Ok(v)
}

/// Values for `names`: `--var`, then `prior` (non-secret values of the last run), then asked.
fn collect_vars(
    names: &[String],
    given: &[String],
    prior: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    for g in given {
        let (k, v) = g
            .split_once('=')
            .ok_or_else(|| anyhow!("--var {g:?}: use NAME=VALUE"))?;
        out.insert(k.trim().to_string(), v.to_string());
    }
    let missing: Vec<&String> = names
        .iter()
        .filter(|n| !out.contains_key(*n) && !prior.contains_key(*n))
        .collect();
    for n in names {
        if !out.contains_key(n)
            && let Some(v) = prior.get(n)
        {
            out.insert(n.clone(), v.clone());
        }
    }
    if missing.is_empty() {
        return Ok(out);
    }
    if !stdin_tty() {
        bail!(
            "missing variables: {} (pass --var NAME=VALUE)",
            missing
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    for n in missing {
        let v = ask_var(n)?;
        out.insert(n.clone(), v);
    }
    Ok(out)
}

// ------------------------------------------------------------------ sidecar files

fn save_sidecar(home: &Path, sc: &Sidecar) -> Result<PathBuf> {
    let body = serde_json::to_vec_pretty(sc)?;
    let file = Path::new(&sc.file);
    let primary = sidecar_path(file);
    let write = |p: &Path| -> std::io::Result<()> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, &body)?;
        std::fs::rename(&tmp, p).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    };
    match write(&primary) {
        Ok(()) => Ok(primary),
        Err(_) => {
            let fb = fallback_sidecar_path(home, file);
            write(&fb).with_context(|| format!("writing {}", fb.display()))?;
            Ok(fb)
        }
    }
}

fn recent_path(home: &Path) -> PathBuf {
    home.join("runbooks").join("recent.json")
}

fn recent(home: &Path) -> Vec<String> {
    std::fs::read(recent_path(home))
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
}

fn push_recent(home: &Path, file: &Path) {
    let f = file.to_string_lossy().into_owned();
    let mut v = recent(home);
    v.retain(|x| x != &f);
    v.push(f);
    if v.len() > MAX_RECENT {
        v.drain(..v.len() - MAX_RECENT);
    }
    let p = recent_path(home);
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(home));
    if let Ok(b) = serde_json::to_vec(&v) {
        let _ = std::fs::write(p, b);
    }
}

fn dur_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let s = ms / 1000;
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

pub(crate) fn render(sc: &Sidecar) -> String {
    let mut s = format!(
        "{} — {}\n",
        sc.title.as_deref().unwrap_or(&sc.file),
        sc.state
    );
    for st in &sc.steps {
        let mut extra = Vec::new();
        if let Some(c) = st.exit_code {
            extra.push(format!("exit {c}"));
        }
        if let Some(d) = st.duration_ms {
            extra.push(dur_ms(d));
        }
        if let Some(r) = &st.reason
            && st.state != StepState::Ok
        {
            extra.push(r.clone());
        }
        s.push_str(&format!(
            "{} {:>2} {:<24} {:<8} {}\n",
            st.state.mark(),
            st.index,
            st.name,
            st.state.as_str(),
            extra.join(", ")
        ));
    }
    s
}

fn status(ctx: &Ctx, file: Option<PathBuf>) -> Result<i32> {
    let home = ctx.home()?;
    let path = match file {
        Some(f) => std::fs::canonicalize(&f).unwrap_or(f),
        None => recent(&home)
            .last()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("no runbook has run yet"))?,
    };
    let sc = rb::load_sidecar(&home, &path)
        .ok_or_else(|| anyhow!("{}: no results yet", path.display()))?;
    let alive = sc.state == "running" && sc.runner_pid.is_some_and(crate::plan::pid_alive);
    let mut v = json!(sc);
    v["runner_alive"] = json!(alive);
    ctx.out(&v, || {
        let mut s = render(&sc);
        if sc.state == "running" && !alive {
            s.push_str(&format!(
                "the runner stopped: lb runbook {} --resume\n",
                sc.file
            ));
        }
        s
    })?;
    Ok(0)
}

fn ls(ctx: &Ctx) -> Result<i32> {
    let home = ctx.home()?;
    let rows: Vec<Value> = recent(&home)
        .iter()
        .rev()
        .filter_map(|f| rb::load_sidecar(&home, Path::new(f)))
        .map(|sc| {
            let ok = sc.steps.iter().filter(|s| s.state == StepState::Ok).count();
            json!({ "file": sc.file, "title": sc.title, "state": sc.state, "ok": ok,
                    "steps": sc.steps.len(), "started_at": sc.started_at })
        })
        .collect();
    let v = json!({ "runbooks": rows });
    ctx.out(&v, || {
        if rows.is_empty() {
            return "no runbooks yet".into();
        }
        rows.iter()
            .map(|r| {
                format!(
                    "{:<10} {}/{}  {}",
                    r["state"].as_str().unwrap_or(""),
                    r["ok"],
                    r["steps"],
                    r["file"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(0)
}

// ------------------------------------------------------------------ running

fn dry_run(ctx: &Ctx, l: &Loaded, start: usize) -> Result<i32> {
    let vars = l.rb.vars();
    let v = json!({
        "file": l.path, "sha256": l.sha256, "trust": l.status.as_str(),
        "title": l.rb.title, "steps": l.rb.steps, "vars": vars, "from": start + 1,
    });
    ctx.out(&v, || {
        let mut s = review_text(l);
        if !vars.is_empty() {
            s.push_str(&format!(
                "\nvariables: {}\n",
                vars.iter()
                    .map(|n| if rb::is_secret(n) {
                        format!("{n} (secret)")
                    } else {
                        n.clone()
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        s.push_str(&format!("trust: {}\n", l.status.as_str()));
        s
    })?;
    Ok(0)
}

fn default_shell(opts: &RunOpts) -> String {
    opts.shell
        .clone()
        .or_else(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "/bin/sh".into())
}

fn shell_name(sh: &str) -> String {
    Path::new(sh)
        .file_name()
        .map(|s| s.to_string_lossy().trim_start_matches('-').to_string())
        .unwrap_or_else(|| "sh".into())
}

/// A 0700 directory for step scripts.
fn script_dir(home: &Path) -> Result<PathBuf> {
    let d = home.join("runbooks").join("steps");
    std::fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
    }
    Ok(d)
}

fn write_script(dir: &Path, name: &str, body: &str) -> Result<PathBuf> {
    let p = dir.join(name);
    let _ = std::fs::remove_file(&p);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&p)
            .with_context(|| format!("writing {}", p.display()))?;
        f.write_all(body.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&p, body)?;
    Ok(p)
}

enum Ask {
    Run,
    Skip,
    Stop,
}

fn ask_step(prompt: &str) -> Result<Ask> {
    if !stdin_tty() {
        bail!("{prompt}: needs a terminal to confirm");
    }
    eprint!("{prompt} ");
    let _ = std::io::stderr().flush();
    Ok(match read_answer()?.to_ascii_lowercase().as_str() {
        "" | "y" | "yes" | "r" | "run" => Ask::Run,
        "s" | "skip" => Ask::Skip,
        _ => Ask::Stop,
    })
}

/// How a step ended.
struct Ended {
    exit: Option<i32>,
    reason: Option<String>,
    /// As measured by the terminal (OSC 133 C to D), when known.
    ms: Option<u64>,
}

/// Runs prepared scripts somewhere.
trait Exec {
    fn run(
        &mut self,
        shell: &str,
        script: &Path,
        timeout: Option<f64>,
        stop: &AtomicBool,
    ) -> Result<Ended>;
}

struct Inline;

impl Exec for Inline {
    fn run(
        &mut self,
        shell: &str,
        script: &Path,
        timeout: Option<f64>,
        stop: &AtomicBool,
    ) -> Result<Ended> {
        let mut child = std::process::Command::new(shell)
            .arg("-e")
            .arg(script)
            .spawn()
            .with_context(|| format!("starting {shell}"))?;
        let t = Instant::now();
        loop {
            if let Some(s) = child.try_wait()? {
                return Ok(Ended {
                    exit: s.code().or_else(|| {
                        #[cfg(unix)]
                        {
                            use std::os::unix::process::ExitStatusExt;
                            s.signal().map(|n| 128 + n)
                        }
                        #[cfg(not(unix))]
                        None
                    }),
                    reason: None,
                    ms: None,
                });
            }
            if let Some(to) = timeout
                && t.elapsed().as_secs_f64() > to
            {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Ended {
                    exit: None,
                    reason: Some(format!("timed out after {}", dur_ms((to * 1000.0) as u64))),
                    ms: None,
                });
            }
            if stop.load(Ordering::Relaxed) {
                // ctrl+c reached the child too (same process group); give it a moment.
                let t2 = Instant::now();
                while t2.elapsed() < Duration::from_secs(2) {
                    if child.try_wait()?.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Ended {
                    exit: None,
                    reason: Some("interrupted".into()),
                    ms: None,
                });
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

struct PaneExec {
    conn: crate::conn::Conn,
    pane: String,
}

fn finished(b: &Value) -> bool {
    b["output_start"].as_i64().is_some_and(|o| o >= 0) && !b["output_end"].is_null()
}

/// The newest block id (`finished_only`: of a command that ended). `pane.blocks` also lists
/// the open block of the current prompt.
fn max_block_id(v: &Value, finished_only: bool) -> Option<u64> {
    v["blocks"]
        .as_array()?
        .iter()
        .filter(|b| !finished_only || finished(b))
        .filter_map(|b| b["id"].as_u64())
        .max()
}

impl PaneExec {
    fn open(ctx: &Ctx, label: &str, cwd: &Path, shell: &str) -> Result<PaneExec> {
        if ctx.remote().is_some() {
            bail!(
                "pane mode needs a local server (the step scripts are local files); use --inline"
            );
        }
        let mut conn = ctx.connect()?;
        let st = conn.call("state.get", json!({}))?;
        // Never the pane this command runs in (it would type into itself).
        let me = std::env::var("LADYBIRD_PANE").unwrap_or_default();
        let mine = st["panes"]
            .get(&me)
            .is_some_and(|p| p["label"].as_str() == Some(label));
        let label = if mine {
            format!("{label}-steps")
        } else {
            label.to_string()
        };
        let label = label.as_str();
        let existing = st["panes"].as_object().and_then(|m| {
            m.values()
                .find(|p| {
                    p["label"].as_str() == Some(label)
                        && p["exit_code"].is_null()
                        && p["id"].as_str() != Some(me.as_str())
                })
                .and_then(|p| p["id"].as_str().map(String::from))
        });
        let pane = match existing {
            Some(p) => p,
            None => {
                let mut p = json!({
                    "command": [shell],
                    "label": label,
                    "cwd": cwd,
                });
                if let Ok(me) = std::env::var("LADYBIRD_PANE")
                    && !me.is_empty()
                    && st["panes"].get(&me).is_some()
                {
                    p["split"] = json!("below");
                    p["target"] = json!(me);
                }
                let r = conn.call("run", p)?;
                r.pointer("/pane/id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("run returned no pane"))?
                    .to_string()
            }
        };
        let mut x = PaneExec { conn, pane };
        x.wait_ready()?;
        Ok(x)
    }

    /// Wait for a prompt with shell integration (the open block of the prompt shows up in
    /// `pane.blocks`). Enter is pressed every few seconds in case the prompt was missed.
    fn wait_ready(&mut self) -> Result<()> {
        let t = Instant::now();
        let mut nudged = Instant::now();
        loop {
            let b = self
                .conn
                .call("pane.blocks", json!({ "target": self.pane, "last": 2 }))?;
            if max_block_id(&b, false).is_some() {
                return Ok(());
            }
            if nudged.elapsed() > Duration::from_secs(3) {
                self.conn
                    .call("pane.input", json!({ "target": self.pane, "data": "\n" }))?;
                nudged = Instant::now();
            }
            if t.elapsed() > SHELL_READY {
                bail!(
                    "pane {} shows no shell-integration blocks (OSC 133); use --inline or a shell with integration",
                    self.pane
                );
            }
            std::thread::sleep(POLL);
        }
    }

    fn alive(&mut self) -> bool {
        self.conn
            .call("state.get", json!({}))
            .ok()
            .is_some_and(|s| {
                s["panes"]
                    .get(&self.pane)
                    .is_some_and(|p| p["exit_code"].is_null())
            })
    }
}

impl Exec for PaneExec {
    fn run(
        &mut self,
        shell: &str,
        script: &Path,
        timeout: Option<f64>,
        stop: &AtomicBool,
    ) -> Result<Ended> {
        let base = max_block_id(
            &self
                .conn
                .call("pane.blocks", json!({ "target": self.pane, "last": 4 }))?,
            true,
        );
        let marker = script
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let line = format!(
            " {} -e {}\n",
            rb::sh_quote(shell),
            rb::sh_quote(&script.to_string_lossy())
        );
        self.conn
            .call("pane.input", json!({ "target": self.pane, "data": line }))?;
        let t = Instant::now();
        let mut interrupted: Option<(Instant, String)> = None;
        let mut checks = 0u32;
        loop {
            let b = self
                .conn
                .call("pane.blocks", json!({ "target": self.pane, "last": 8 }))?;
            let done = b["blocks"].as_array().and_then(|bs| {
                bs.iter().find(|x| {
                    x["id"].as_u64() > base
                        && finished(x)
                        && x["command"].as_str().is_none_or(|c| {
                            c.replace(['\n', ' '], "")
                                .contains(&marker.replace(' ', ""))
                        })
                })
            });
            if let Some(d) = done {
                let exit = d["exit_code"].as_i64().map(|c| c as i32);
                return Ok(Ended {
                    exit,
                    reason: interrupted.map(|i| i.1).or_else(|| {
                        exit.is_none()
                            .then(|| "no exit code (the shell reported none)".into())
                    }),
                    ms: d["ended_ms"]
                        .as_u64()
                        .zip(d["started_ms"].as_u64())
                        .map(|(e, s)| e.saturating_sub(s)),
                });
            }
            checks += 1;
            if checks.is_multiple_of(20) && !self.alive() {
                bail!("the runbook pane {} closed", self.pane);
            }
            match &interrupted {
                Some((at, why)) => {
                    if at.elapsed() > Duration::from_secs(5) {
                        return Ok(Ended {
                            exit: None,
                            reason: Some(why.clone()),
                            ms: None,
                        });
                    }
                }
                None => {
                    let why = if stop.load(Ordering::Relaxed) {
                        Some("interrupted".to_string())
                    } else if let Some(to) = timeout
                        && t.elapsed().as_secs_f64() > to
                    {
                        Some(format!("timed out after {}", dur_ms((to * 1000.0) as u64)))
                    } else {
                        None
                    };
                    if let Some(w) = why {
                        let _ = self.conn.call(
                            "pane.input",
                            json!({ "target": self.pane, "data": "\u{3}" }),
                        );
                        interrupted = Some((Instant::now(), w));
                    }
                }
            }
            std::thread::sleep(POLL);
        }
    }
}

/// Where to begin; `None` when `--resume` finds nothing left.
fn first_step(b: &rb::Runbook, prior: Option<&Sidecar>, opts: &RunOpts) -> Result<Option<usize>> {
    if let Some(f) = &opts.from {
        let found = b.find(f).ok_or_else(|| {
            anyhow!(
                "no step {f:?} (steps: {})",
                b.steps
                    .iter()
                    .map(|s| format!("{} {}", s.index, s.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
        return Ok(Some(found));
    }
    Ok(match prior.filter(|_| opts.resume) {
        Some(p) => p.next_pending().filter(|i| *i < b.steps.len()),
        None => Some(0),
    })
}

/// The steps before `start`: the last run's results when it was the same list of steps.
fn keep_earlier(sc: &mut Sidecar, prior: Option<&Sidecar>, start: usize) {
    for i in 0..start {
        let same = prior.and_then(|p| {
            p.steps
                .get(i)
                .filter(|r| r.name == sc.steps[i].name && p.steps.len() == sc.steps.len())
        });
        match same {
            Some(r) => sc.steps[i] = r.clone(),
            None if sc.steps[i].state == StepState::Pending => {
                sc.steps[i].state = StepState::Skipped;
                sc.steps[i].reason = Some("before --from".into());
            }
            None => {}
        }
    }
}

/// Whether a step that ended went well, and if not, why.
fn judge(step: &rb::Step, ended: &Ended) -> (bool, Option<String>) {
    if ended.reason.is_some() {
        return (false, ended.reason.clone());
    }
    match ended.exit {
        Some(c) if step.expect_exit.contains(&c) => (true, None),
        Some(_) => {
            let codes: Vec<String> = step.expect_exit.iter().map(ToString::to_string).collect();
            (false, Some(format!("expected exit {}", codes.join(" or "))))
        }
        None => (false, Some("no exit code".into())),
    }
}

fn run_file(ctx: &Ctx, file: &Path, opts: RunOpts) -> Result<i32> {
    let home = ctx.home()?;
    let l = load(&home, file)?;
    if l.rb.steps.is_empty() {
        bail!(
            "{}: no runnable steps (fenced blocks tagged sh, bash, zsh or console)",
            l.path.display()
        );
    }
    let prior = rb::load_sidecar(&home, &l.path);
    let Some(start) = first_step(&l.rb, prior.as_ref(), &opts)? else {
        eprintln!("lb: nothing left to run");
        return Ok(0);
    };
    if opts.dry_run {
        return dry_run(ctx, &l, start);
    }
    gate(&home, &l, opts.expect_sha256.as_deref())?;

    let names: Vec<String> = {
        let mut v = Vec::new();
        for s in &l.rb.steps[start..] {
            if s.skip {
                continue;
            }
            for n in s.vars() {
                if !v.contains(&n) {
                    v.push(n);
                }
            }
        }
        v
    };
    let resuming = opts.from.is_some() || opts.resume;
    let prior_vars = match (&prior, resuming) {
        (Some(p), true) => p.vars.clone(),
        _ => BTreeMap::new(),
    };
    let vars = collect_vars(&names, &opts.vars, &prior_vars)?;

    let mode = if opts.inline { "inline" } else { "pane" };
    let mut sc = Sidecar::new(&l.path, &l.sha256, &l.rb, mode, now_f());
    sc.runner_pid = Some(std::process::id());
    // With the values of the last run that these steps did not need: a later `--from` an earlier
    // step still finds them.
    sc.vars = prior_vars
        .iter()
        .chain(&vars)
        .filter(|(k, _)| !rb::is_secret(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    keep_earlier(&mut sc, prior.as_ref(), start);
    save_sidecar(&home, &sc)?;
    push_recent(&home, &l.path);

    let base = l
        .path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let sh = default_shell(&opts);
    let sh_name = shell_name(&sh);
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    let _ = signal_hook::flag::register(signal_hook::consts::SIGINT, stop.clone());
    #[cfg(unix)]
    let _ = signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone());

    let mut exec: Box<dyn Exec> = if opts.inline {
        Box::new(Inline)
    } else {
        let stem = l
            .path
            .file_stem()
            .map(|s| rb::slug(&s.to_string_lossy()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "runbook".into());
        let label = opts.label.clone().unwrap_or(format!("runbook-{stem}"));
        let px = match PaneExec::open(ctx, &label, &base, &sh) {
            Ok(p) => p,
            Err(e) => {
                sc.state = "failed".into();
                sc.finished_at = Some(now_f());
                save_sidecar(&home, &sc)?;
                return Err(e);
            }
        };
        sc.pane = Some(px.pane.clone());
        save_sidecar(&home, &sc)?;
        eprintln!("lb: running in pane {} ({label})", px.pane);
        Box::new(px)
    };
    let dir = script_dir(&home)?;
    let total = l.rb.steps.len();
    let nonce = format!(
        "{}-{}",
        std::process::id(),
        (now_f() * 1000.0) as u64 % 1_000_000
    );
    let mut failed = false;
    let mut cancelled = false;
    let verbose = !ctx.json_mode();

    for i in start..total {
        let step = &l.rb.steps[i];
        if step.skip {
            continue;
        }
        if failed && !opts.keep_going {
            break;
        }
        if stop.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        if opts.step || step.confirm {
            let prompt = format!(
                "▶ [{}/{}] {} — Enter runs it, s skips, q stops:",
                step.index, total, step.name
            );
            let ans = match ask_step(&prompt) {
                Ok(a) => a,
                Err(e) => {
                    mark(
                        &mut sc.steps[i],
                        StepState::Failed,
                        None,
                        None,
                        Some(e.to_string()),
                    );
                    save_sidecar(&home, &sc)?;
                    failed = true;
                    continue;
                }
            };
            match ans {
                Ask::Run => {}
                Ask::Skip => {
                    mark(
                        &mut sc.steps[i],
                        StepState::Skipped,
                        None,
                        None,
                        Some("skipped".into()),
                    );
                    save_sidecar(&home, &sc)?;
                    continue;
                }
                Ask::Stop => {
                    cancelled = true;
                    break;
                }
            }
        }
        let prepared = match rb::step_script(step, total, &vars, &base, &sh_name, !opts.inline) {
            Ok(p) => p,
            Err(e) => {
                mark(&mut sc.steps[i], StepState::Failed, None, None, Some(e));
                save_sidecar(&home, &sc)?;
                failed = true;
                continue;
            }
        };
        if verbose && opts.inline {
            if std::io::stderr().is_terminal() {
                eprintln!("\x1b[2m# [{}/{}] {}\x1b[0m", step.index, total, step.name);
            } else {
                eprintln!("# [{}/{}] {}", step.index, total, step.name);
            }
        }
        let path = write_script(
            &dir,
            &format!("{nonce}-{}.sh", step.index),
            &prepared.script,
        )?;
        sc.steps[i].state = StepState::Running;
        sc.steps[i].started_at = Some(now_f());
        sc.steps[i].exit_code = None;
        sc.steps[i].duration_ms = None;
        sc.steps[i].reason = None;
        save_sidecar(&home, &sc)?;
        let t = Instant::now();
        let res = exec.run(prepared.shell, &path, step.timeout, &stop);
        let _ = std::fs::remove_file(&path);
        let mut ms = t.elapsed().as_millis() as u64;
        let ended = match res {
            Ok(e) => {
                ms = e.ms.unwrap_or(ms);
                e
            }
            Err(e) => {
                mark(
                    &mut sc.steps[i],
                    StepState::Failed,
                    None,
                    Some(ms),
                    Some(format!("{e:#}")),
                );
                sc.state = "failed".into();
                sc.finished_at = Some(now_f());
                save_sidecar(&home, &sc)?;
                return Err(e);
            }
        };
        let (ok, reason) = judge(step, &ended);
        if stop.load(Ordering::Relaxed) {
            cancelled = true;
        }
        mark(
            &mut sc.steps[i],
            if ok { StepState::Ok } else { StepState::Failed },
            ended.exit,
            Some(ms),
            reason,
        );
        save_sidecar(&home, &sc)?;
        if verbose {
            let r = &sc.steps[i];
            eprintln!(
                "{} [{}/{}] {} {}{}",
                r.state.mark(),
                step.index,
                total,
                step.name,
                dur_ms(ms),
                r.reason
                    .as_deref()
                    .map(|x| format!(" ({x})"))
                    .unwrap_or_default()
            );
        }
        if !ok {
            failed = true;
        }
        if cancelled {
            break;
        }
    }
    // Results kept from an earlier run (--from, --resume) count too.
    let failed = failed || sc.steps.iter().any(|s| s.state == StepState::Failed);
    sc.state = if cancelled {
        "cancelled"
    } else if failed {
        "failed"
    } else {
        "succeeded"
    }
    .into();
    sc.finished_at = Some(now_f());
    sc.runner_pid = None;
    save_sidecar(&home, &sc)?;
    ctx.out(&json!(sc), || {
        if verbose { render(&sc) } else { String::new() }
    })?;
    Ok(if cancelled {
        130
    } else if failed {
        1
    } else {
        0
    })
}

fn mark(
    r: &mut StepResult,
    state: StepState,
    exit: Option<i32>,
    ms: Option<u64>,
    reason: Option<String>,
) {
    r.state = state;
    r.exit_code = exit;
    if ms.is_some() {
        r.duration_ms = ms;
    }
    r.reason = reason;
}

// ------------------------------------------------------------------ lb plan interop

/// For a plan task `runbook = "file.md"`: load it, ask for trust (at a terminal) and return the
/// command that runs exactly these bytes inline in the task pane.
pub(crate) fn plan_command(
    home: &Path,
    file: &Path,
    vars: &BTreeMap<String, String>,
    interactive: bool,
) -> Result<Vec<String>> {
    let l = load(home, file)?;
    if l.rb.steps.is_empty() {
        bail!("{}: no runnable steps", l.path.display());
    }
    if l.status != TrustStatus::Trusted {
        if !(interactive && stdin_tty()) {
            bail!(
                "runbook {} is not trusted: review it with `lb runbook trust {}`",
                l.path.display(),
                l.path.display()
            );
        }
        eprintln!("{}", review_text(&l));
        eprint!("A plan task runs this runbook. [t]rust, run [o]nce, or don't run [N]: ");
        let _ = std::io::stderr().flush();
        match read_answer()?.to_ascii_lowercase().as_str() {
            "t" | "trust" => trust::allow(home, &l.path, &l.sha256).map_err(|e| anyhow!(e))?,
            "o" | "once" => {}
            _ => bail!("runbook {} not approved", l.path.display()),
        }
    }
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "lb".into());
    let mut cmd = vec![
        exe,
        "--home".into(),
        home.to_string_lossy().into_owned(),
        "runbook".into(),
        "--inline".into(),
        "--expect-sha256".into(),
        l.sha256.clone(),
    ];
    for (k, v) in vars {
        cmd.push("--var".into());
        cmd.push(format!("{k}={v}"));
    }
    cmd.push(l.path.to_string_lossy().into_owned());
    Ok(cmd)
}
