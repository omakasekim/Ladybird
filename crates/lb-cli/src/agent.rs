//! `lb agent`: spawn coding agents in panes, list them, watch their state with CLI hooks, and
//! route permission prompts (`pending` / `answer`). No runtime: hooks are plain shell commands.
//!
//! Spawn rules (command, initial prompt, resume) live in [`RULES`]; see docs/mcp.md.

use crate::conn::{Incoming, ServerError};
use crate::{Ctx, SplitArg, insert_opt, local_cwd, overview, pane_line, send_bytes, str_of, text};
use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const MAX_PROMPT_BYTES: usize = 256 * 1024;
const MAX_HOOKS: usize = 8;
const HOOK_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const PROMPT_MAX_LINES: usize = 20;
const PROMPT_SEARCH_UP: usize = 6;
const PROMPT_NO_CUE_LINES: usize = 8;
/// Non-blank lines kept above the question (the command or edit it is about).
const PROMPT_CONTEXT_LINES: usize = 3;

/// All cues that indicate a permission/confirmation prompt on a terminal screen.
const ALL_CUES: &[&str] = &[
    "do you want",
    "allow",
    "approve",
    "permission",
    "proceed",
    "continue?",
    "(y/n)",
    "[y/n]",
    "yes/no",
    "❯ 1.",
    "> 1.",
];

/// An agent that can be started: one of those Ladybird knows, or one of the user's own (`agents` in init.lua).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kind {
    name: String,
    /// The program, with what it always gets.
    command: Vec<String>,
    /// What the server calls it.
    agent: &'static str,
    /// The option before the prompt, and the one that takes it after a `=`. `None`: the prompt is the last word.
    prompt: Option<(String, Option<String>)>,
    /// What opens the last conversation.
    resume: Vec<String>,
}

impl Kind {
    /// One that Ladybird knows.
    pub fn known(name: &str) -> Option<Kind> {
        let interactive = || Some(("-i".into(), Some("--prompt-interactive".into())));
        let (agent, prompt, resume): (_, _, &[&str]) = match name {
            "claude" => ("claude", None, &["--continue"]),
            "codex" => ("codex", None, &["resume", "--last"]),
            "gemini" => ("gemini", interactive(), &["--resume", "latest"]),
            "agy" => ("gemini", interactive(), &["--continue"]),
            _ => return None,
        };
        Some(Kind {
            name: name.into(),
            command: vec![name.into()],
            agent,
            prompt,
            resume: resume.iter().map(|w| (*w).into()).collect(),
        })
    }

    fn own(a: lb_common::agents::Agent) -> Kind {
        Kind {
            name: a.name,
            command: a.command,
            agent: "other",
            prompt: a.prompt.map(|p| {
                let long = p.starts_with("--").then(|| p.clone());
                (p, long)
            }),
            resume: a.resume,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Look up a name: what Ladybird knows, then `agents` in the settings of the server, where the agent will run.
pub(crate) fn find_kind(ctx: &Ctx, name: &str) -> Result<Kind> {
    if let Some(k) = Kind::known(name) {
        return Ok(k);
    }
    let cfg = ctx.call("config.get", json!({}))?;
    kind_in(&cfg["settings"], name)
}

fn kind_in(settings: &Value, name: &str) -> Result<Kind> {
    let found = lb_common::agents::find(settings, name).map_err(|e| anyhow!(e))?;
    found.map(Kind::own).ok_or_else(|| {
        let mut all: Vec<&str> = lb_common::agents::KNOWN.to_vec();
        all.extend(lb_common::agents::names(settings));
        anyhow!(
            "unknown agent {}: there are {}",
            crate::text::clean(name),
            crate::text::clean(&all.join(", "))
        )
    })
}

/// Takes any name that an agent can have, and offers those Ladybird knows to the shell's completion and the help.
#[derive(Clone)]
pub struct KindName;

impl clap::builder::TypedValueParser for KindName {
    type Value = String;

    fn parse_ref(
        &self,
        cmd: &clap::Command,
        arg: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<String, clap::Error> {
        let name = value.to_string_lossy();
        if lb_common::agents::is_name(&name) {
            return Ok(name.into_owned());
        }
        // The usual message, with the names there are.
        clap::builder::PossibleValuesParser::new(lb_common::agents::KNOWN)
            .parse_ref(cmd, arg, value)
    }

    fn possible_values(
        &self,
    ) -> Option<Box<dyn Iterator<Item = clap::builder::PossibleValue> + '_>> {
        let all = lb_common::agents::KNOWN.iter();
        Some(Box::new(all.map(clap::builder::PossibleValue::new)))
    }
}

#[derive(Subcommand)]
pub enum AgentCmd {
    /// Start an agent in a new pane with its resume rule; prints the pane id.
    Spawn {
        /// The agent: one of these, or one of your own from `agents` in init.lua (docs/mcp.md).
        #[arg(value_parser = KindName)]
        kind: String,
        /// Initial prompt from a file.
        #[arg(long, value_name = "FILE", conflicts_with = "prompt")]
        prompt_file: Option<PathBuf>,
        /// Initial prompt text (may start with `-`: `--prompt "-v is broken"`).
        #[arg(long, allow_hyphen_values = true)]
        prompt: Option<String>,
        /// Unique pane label (any command accepts it as a target).
        #[arg(long, short)]
        label: Option<String>,
        /// Where: right, left, below, above (split) or tab (default: tab).
        #[arg(long, short)]
        split: Option<SplitArg>,
        /// Pane to split (default: the active pane).
        #[arg(long)]
        target: Option<String>,
        /// Working directory (default: the current directory, for local servers).
        #[arg(long)]
        cwd: Option<String>,
        /// Session id or name.
        #[arg(long)]
        session: Option<String>,
        /// Executable to run instead of the agent's default name (wrappers, tests).
        #[arg(long, value_name = "PATH")]
        bin: Option<String>,
        /// Do not record the calling pane ($LADYBIRD_PANE) as the parent in the session tree.
        #[arg(long)]
        no_lineage: bool,
        /// Run in a new git worktree on branch lb/NAME (default name: the label or the kind).
        #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "")]
        worktree: Option<String>,
        /// Where worktrees go (default <repo>/.ladybird/worktrees; env LADYBIRD_WORKTREE_ROOT).
        #[arg(long, value_name = "DIR", requires = "worktree")]
        worktree_root: Option<String>,
        /// Commit or branch the worktree starts from (default HEAD).
        #[arg(long, value_name = "REF", requires = "worktree")]
        base: Option<String>,
        /// Extra arguments for the agent (kept in the resume command too).
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Finish an agent's worktree: --merge, --pr (needs gh) or --discard; no flag reports.
    Finish {
        /// Pane id or label of the agent, or the worktree name.
        target: String,
        /// Merge the branch into --into (default: the main checkout's current branch).
        #[arg(long, conflicts_with_all = ["pr", "discard"])]
        merge: bool,
        /// Push the branch (never forced) and open a pull request with gh.
        #[arg(long, conflicts_with = "discard")]
        pr: bool,
        /// Remove the worktree and delete its branch (refuses unmerged work without --force).
        #[arg(long)]
        discard: bool,
        /// Target branch (default: the branch checked out in the main repository).
        #[arg(long, value_name = "BRANCH")]
        into: Option<String>,
        /// Commit uncommitted changes in the worktree first (message default "lb: NAME").
        #[arg(long, value_name = "MSG", num_args = 0..=1, default_missing_value = "")]
        commit: Option<String>,
        /// Remote for --pr.
        #[arg(long, default_value = "origin")]
        remote: String,
        /// Keep the worktree (and branch) after --merge or --pr.
        #[arg(long)]
        keep: bool,
        /// Discard unmerged commits or uncommitted changes; finish while the agent works.
        #[arg(long)]
        force: bool,
    },
    /// List worktrees created by lb (from $LADYBIRD_HOME/worktrees).
    Worktrees,
    /// What every agent does, what it waits for and since when (default).
    #[command(alias = "list")]
    Ls {
        /// Include every pane, not only agents.
        #[arg(long)]
        all: bool,
    },
    /// Stream agent state changes; run hook commands on them.
    Watch {
        /// Shell command run when an agent starts waiting (env: LB_PANE LB_LABEL LB_AGENT LB_STATE LB_PREVIOUS LB_REASON LB_TITLE LB_CWD).
        #[arg(long, value_name = "CMD")]
        on_waiting: Option<String>,
        /// Shell command run when an agent fails.
        #[arg(long, value_name = "CMD")]
        on_failed: Option<String>,
        /// Shell command run when an agent is done.
        #[arg(long, value_name = "CMD")]
        on_done: Option<String>,
        /// Shell command run on every state change.
        #[arg(long, value_name = "CMD")]
        on_change: Option<String>,
        /// Watch every pane, not only agents.
        #[arg(long)]
        all: bool,
        /// Exit after this many state changes.
        #[arg(long, value_name = "N")]
        count: Option<u64>,
    },
    /// List agents waiting on a permission prompt, with the prompt text.
    Pending,
    /// Answer an agent's prompt: SENDS KEYSTROKES to the agent (escapes like \r \e \x03 work).
    Answer {
        target: String,
        /// The keys, e.g. "1", "y", "\r".
        keys: String,
        /// Press enter afterwards.
        #[arg(long)]
        enter: bool,
        /// Send the keys as is (no escape processing).
        #[arg(long)]
        raw: bool,
        /// Send even when the pane is not waiting.
        #[arg(long)]
        force: bool,
    },
    /// Wait until an agent reaches one of the states (default: waiting, done, failed).
    Wait {
        target: String,
        /// Comma-separated states.
        #[arg(long, value_delimiter = ',', default_value = "waiting,done,failed")]
        state: Vec<String>,
        /// Give up after this many seconds (exit 124).
        #[arg(long, short)]
        timeout: Option<f64>,
    },
}

pub fn run(ctx: &Ctx, cmd: Option<AgentCmd>) -> Result<i32> {
    match cmd.unwrap_or(AgentCmd::Ls { all: false }) {
        AgentCmd::Spawn {
            kind,
            prompt_file,
            prompt,
            label,
            split,
            target,
            cwd,
            session,
            bin,
            no_lineage,
            worktree,
            worktree_root,
            base,
            args,
        } => {
            let prompt = match (prompt, prompt_file) {
                (Some(p), _) => Some(p),
                (None, Some(path)) => Some(read_prompt_file(&path)?),
                (None, None) => None,
            };
            let res = spawn_agent(
                ctx,
                &Spawn {
                    kind: find_kind(ctx, &kind)?,
                    prompt,
                    label,
                    split,
                    target,
                    cwd,
                    session,
                    bin,
                    no_lineage,
                    worktree,
                    worktree_root,
                    base,
                    args,
                    env: Vec::new(),
                },
            )?;
            ctx.out(&res, || {
                let mut s = pane_line(&res);
                if let Some(p) = res.pointer("/worktree/path").and_then(Value::as_str) {
                    s.push_str(&format!("\n  worktree {p}"));
                }
                s
            })?;
            Ok(0)
        }
        AgentCmd::Finish {
            target,
            merge,
            pr,
            discard,
            into,
            commit,
            remote,
            keep,
            force,
        } => {
            let mode = if merge {
                crate::worktree::Mode::Merge
            } else if pr {
                crate::worktree::Mode::Pr
            } else if discard {
                crate::worktree::Mode::Discard
            } else {
                crate::worktree::Mode::Report
            };
            let opts = crate::worktree::FinishOpts {
                mode,
                into,
                force,
                keep,
                commit,
                remote,
            };
            let (v, code) = crate::worktree::finish(ctx, &target, &opts)?;
            ctx.out(&v, || crate::worktree::human(&v))?;
            Ok(code)
        }
        AgentCmd::Worktrees => {
            let recs = crate::worktree::records(ctx);
            let v = json!({ "worktrees": recs });
            ctx.out(&v, || {
                if recs.is_empty() {
                    return "no worktrees".to_string();
                }
                recs.iter()
                    .map(|w| {
                        format!(
                            "{:<20} {:<24} {:<6} {}",
                            w.name,
                            w.branch,
                            w.pane.as_deref().unwrap_or("-"),
                            w.path
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
            Ok(0)
        }
        AgentCmd::Ls { all } => ls(ctx, all),
        AgentCmd::Watch {
            on_waiting,
            on_failed,
            on_done,
            on_change,
            all,
            count,
        } => watch(ctx, on_waiting, on_failed, on_done, on_change, all, count),
        AgentCmd::Pending => cmd_pending(ctx),
        AgentCmd::Answer {
            target,
            keys,
            enter,
            raw,
            force,
        } => answer(ctx, target, keys, enter, raw, force),
        AgentCmd::Wait {
            target,
            state,
            timeout,
        } => wait(ctx, target, state, timeout),
    }
}

/// The command that starts an agent, the one with which it goes on after a restart, and what the server calls it.
pub(crate) fn build_spawn_cmd(
    kind: &Kind,
    bin_override: Option<&str>,
    args: &[String],
    prompt: Option<&str>,
) -> Result<(Vec<String>, Vec<String>, &'static str)> {
    let mut command = kind.command.clone();
    if let Some(bin) = bin_override.filter(|s| !s.is_empty()) {
        command[0] = bin.to_string();
    }
    command.extend(args.iter().cloned());
    let mut resume = command.clone();
    if let Some(p) = prompt {
        push_prompt(&mut command, kind, p)?;
    }
    resume.extend(kind.resume.iter().cloned());
    Ok((command, resume, kind.agent))
}

/// Append the initial prompt so the agent never reads it as a flag, even when it starts with `-`.
///
/// Positional prompts (claude, codex) get a `--` end-of-options marker first; both CLIs use
/// standard parsers (commander, clap) that honour it. Flag prompts (gemini's yargs, agy's Go
/// `flag`) would take a leading-dash value for another flag after `-i`, so the long form
/// `--prompt-interactive=PROMPT` is used there instead. Ordinary prompts keep the plain shape.
fn push_prompt(command: &mut Vec<String>, kind: &Kind, prompt: &str) -> Result<()> {
    let dashed = prompt.starts_with('-');
    match &kind.prompt {
        Some((_, Some(long))) if dashed => command.push(format!("{long}={prompt}")),
        Some((flag, None)) if dashed => bail!(
            "{} would read a prompt that starts with - as an option after {flag}",
            kind.name
        ),
        Some((flag, _)) => {
            command.push(flag.clone());
            command.push(prompt.to_string());
        }
        None => {
            if dashed {
                command.push("--".to_string());
            }
            // One word may be the name of a subcommand (`claude update`), with `--` too. With a
            // space behind it, it is not, and reads the same.
            let word = !prompt.is_empty()
                && prompt
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b));
            command.push(format!("{prompt}{}", if word { " " } else { "" }));
        }
    }
    Ok(())
}

pub(crate) fn read_prompt_file(path: &Path) -> Result<String> {
    let f = std::fs::File::open(path)
        .with_context(|| format!("opening prompt file {}", path.display()))?;
    let mut buf = Vec::new();
    f.take((MAX_PROMPT_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .with_context(|| format!("reading prompt file {}", path.display()))?;
    if buf.len() > MAX_PROMPT_BYTES {
        bail!("prompt file {} is larger than 256 KiB", path.display());
    }
    let s = String::from_utf8(buf)
        .with_context(|| format!("prompt file {} is not valid UTF-8", path.display()))?;
    Ok(s.trim_end_matches(['\r', '\n']).to_string())
}

fn local_hostname(ctx: &Ctx) -> Option<String> {
    let home = ctx.home().ok()?;
    let mut local = crate::home::try_connect_local(&home)?;
    let info = local.call("server.info", json!({})).ok()?;
    let host = info.get("hostname").and_then(Value::as_str)?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

/// Everything `lb agent spawn` takes (also used by plans and MCP).
pub(crate) struct Spawn {
    pub kind: Kind,
    pub prompt: Option<String>,
    pub label: Option<String>,
    pub split: Option<SplitArg>,
    pub target: Option<String>,
    pub cwd: Option<String>,
    pub session: Option<String>,
    pub bin: Option<String>,
    pub no_lineage: bool,
    /// `Some("")`: a worktree named after the label (or the kind).
    pub worktree: Option<String>,
    pub worktree_root: Option<String>,
    pub base: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Start an agent; returns the `run` result plus `worktree` when one was created.
pub(crate) fn spawn_agent(ctx: &Ctx, sp: &Spawn) -> Result<Value> {
    let (command, resume, agent) =
        build_spawn_cmd(&sp.kind, sp.bin.as_deref(), &sp.args, sp.prompt.as_deref())?;

    let mut p = json!({
        "command": command,
        "resume": resume,
        "agent": agent,
    });
    insert_opt(&mut p, "label", sp.label.clone().map(Value::String));
    insert_opt(&mut p, "split", sp.split.map(|s| json!(s.as_str())));
    insert_opt(&mut p, "target", sp.target.clone().map(Value::String));
    insert_opt(&mut p, "session", sp.session.clone().map(Value::String));
    if !sp.env.is_empty() {
        let env: serde_json::Map<String, Value> = sp
            .env
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        insert_opt(&mut p, "env", Some(Value::Object(env)));
    }

    let wt = match &sp.worktree {
        Some(name) => {
            if ctx.remote().is_some() {
                bail!("--worktree needs a local server (git runs on this machine)");
            }
            let dir = crate::worktree::start_dir(sp.cwd.as_deref())?;
            let name = if !name.is_empty() {
                name.clone()
            } else {
                sp.label.clone().unwrap_or_else(|| sp.kind.name.clone())
            };
            let mut w = crate::worktree::create(
                &dir,
                &name,
                sp.base.as_deref(),
                sp.worktree_root.as_deref(),
            )?;
            w.label = sp.label.clone();
            // Recorded before the agent starts, so an interrupted spawn can still be finished.
            if let Err(e) = crate::worktree::save_record(ctx, &w) {
                crate::worktree::rollback(ctx, &w);
                return Err(e);
            }
            Some(w)
        }
        None => None,
    };
    let cwd = match &wt {
        Some(w) => Some(w.path.clone()),
        None => local_cwd(ctx, sp.cwd.clone()),
    };
    insert_opt(&mut p, "cwd", cwd.map(Value::String));

    let mut lin = json!({});
    if !sp.no_lineage
        && let Ok(parent) = std::env::var("LADYBIRD_PANE")
        && !parent.is_empty()
    {
        let origin = if ctx.remote().is_some() {
            local_hostname(ctx)
        } else {
            None
        };
        if ctx.remote().is_none() || origin.is_some() {
            lin["parent"] = json!(parent);
            insert_opt(&mut lin, "label", sp.label.clone().map(Value::String));
            insert_opt(&mut lin, "origin", origin.map(Value::String));
        }
    }
    if let Some(w) = &wt {
        lin["worktree"] = w.lineage_json();
        if lin.get("label").is_none() {
            lin["label"] = json!(w.name);
        }
    }
    if lin.as_object().is_some_and(|o| !o.is_empty()) {
        insert_opt(&mut p, "lineage", Some(lin));
    }

    // Set once the server may have started the agent without us hearing about it.
    let mut unanswered = false;
    let res = ctx.connect().and_then(|mut c| {
        let r = match c.call("run", p.clone()) {
            // Our own pane may be gone: start without a parent rather than fail.
            Err(e)
                if p.pointer("/lineage/parent").is_some()
                    && e.downcast_ref::<ServerError>().is_some_and(|se| {
                        se.code == "not_found" && se.message.contains("pane")
                    }) =>
            {
                if let Some(l) = p.get_mut("lineage").and_then(Value::as_object_mut) {
                    l.remove("parent");
                    l.remove("origin");
                    if l.is_empty() {
                        p.as_object_mut().map(|o| o.remove("lineage"));
                    }
                }
                c.call("run", p)
            }
            r => r,
        };
        unanswered = r.as_ref().is_err_and(|e| !e.is::<ServerError>());
        r
    });
    let mut res = match res {
        Ok(r) => r,
        Err(e) => {
            return Err(match &wt {
                Some(w) if unanswered => e.context(format!(
                    "the server did not answer, so the agent may be running: the worktree {} is kept (lb agent finish {})",
                    w.path, w.name
                )),
                Some(w) => {
                    crate::worktree::rollback(ctx, w);
                    e
                }
                None => e,
            });
        }
    };
    if let Some(mut w) = wt {
        w.pane = res
            .pointer("/pane/id")
            .and_then(Value::as_str)
            .map(String::from);
        if let Err(e) = crate::worktree::save_record(ctx, &w) {
            eprintln!("lb: could not record worktree {}: {e:#}", w.name);
        }
        res["worktree"] = json!(w);
    }
    Ok(res)
}

pub(crate) fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn shorten_cwd(path: &str, home: Option<&str>) -> String {
    let Some(h) = home.filter(|h| !h.is_empty()) else {
        return path.to_string();
    };
    let h = h.trim_end_matches('/');
    if h.is_empty() {
        return path.to_string();
    }
    if path == h {
        "~".to_string()
    } else if let Some(rest) = path.strip_prefix(h)
        && rest.starts_with('/')
    {
        format!("~{rest}")
    } else {
        path.to_string()
    }
}

fn sorted_panes(state: &Value) -> Vec<(&str, &Value)> {
    let Some(map) = state.get("panes").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut panes: Vec<(&str, &Value)> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
    panes.sort_by_key(|(id, _)| (lb_proto::model::pane_number(id).unwrap_or(u32::MAX), *id));
    panes
}

fn is_agent_pane(pane: &Value) -> bool {
    pane.get("agent").is_some_and(|v| !v.is_null())
}

fn pane_status_fields(pane: &Value) -> (&str, Option<String>, Option<u64>) {
    let status = pane.get("status");
    let state = status
        .and_then(|s| s.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("idle");
    let reason = status
        .and_then(|s| s.get("reason"))
        .and_then(Value::as_str)
        .map(String::from);
    let since = status.and_then(|s| s.get("since")).and_then(Value::as_u64);
    (state, reason, since)
}

fn ls(ctx: &Ctx, all: bool) -> Result<i32> {
    let mut conn = ctx.connect()?;
    let st = conn.call("state.get", json!({}))?;
    let mut panes = sorted_panes(&st);
    panes.retain(|(_, p)| all || is_agent_pane(p));
    let rows = overview::rows(&mut conn, &st, panes)?;
    ctx.out(&json!({ "agents": rows }), || {
        let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
        let cols = crate::attach::term_size().map(|(c, _)| usize::from(c));
        overview::render(&rows, all, home.as_deref(), cols)
    })?;
    Ok(0)
}

#[derive(Default, Clone)]
struct PaneInfo {
    label: String,
    agent: String,
    title: String,
    cwd: String,
    state: String,
}

impl PaneInfo {
    fn of(pane: &Value) -> PaneInfo {
        PaneInfo {
            label: str_of(pane, "label").to_string(),
            agent: str_of(pane, "agent").to_string(),
            title: str_of(pane, "title").to_string(),
            cwd: str_of(pane, "cwd").to_string(),
            state: pane_status_fields(pane).0.to_string(),
        }
    }
}

/// The panes for `watch`, and which changes it has kept back.
#[derive(Default)]
struct Watched {
    panes: HashMap<String, PaneInfo>,
    /// The last change of each pane that had no agent then. One that is typed into a shell is known a moment
    /// after its command has started.
    early: HashMap<String, Value>,
    /// The agent of each pane that has lost it while it was at work: `claude -p ...; make`, or the server has
    /// looked between the end of the agent and that of its command. The end of the command is told as its own.
    ended: HashMap<String, String>,
}

impl Watched {
    /// The whole state is there again. Returns the changes that turned out to be an agent's.
    fn on_state(&mut self, state: &Value) -> Vec<Value> {
        let Some(panes) = state.get("panes").and_then(Value::as_object) else {
            return Vec::new();
        };
        let info = |(id, p): (&String, &Value)| (id.clone(), PaneInfo::of(p));
        let before = std::mem::replace(&mut self.panes, panes.iter().map(info).collect());
        let at_work = |(_, p): &(String, PaneInfo)| !p.agent.is_empty() && p.state == "working";
        let agents = before.into_iter().filter(at_work);
        self.ended.extend(agents.map(|(id, p)| (id, p.agent)));
        let panes = &self.panes;
        self.ended
            .retain(|id, _| panes.get(id).is_some_and(|p| p.agent.is_empty()));
        self.early.retain(|id, _| panes.contains_key(id));
        let known = |id: &String, change: &mut Value| {
            let state = pane_status_fields(change).0;
            let p = panes.get(id);
            p.is_some_and(|p| !p.agent.is_empty() && p.state == state)
        };
        self.early.extract_if(known).map(|(_, c)| c).collect()
    }

    /// A pane has changed its state. `now`: the pane as the server has it, which may be later. Returns it with
    /// the agent whose change this is.
    fn on_change(&mut self, id: &str, now: Option<&Value>, change: &Value) -> PaneInfo {
        let mut info = now.map(PaneInfo::of).unwrap_or_default();
        let had = self.panes.insert(id.to_string(), info.clone());
        self.early.remove(id);
        let ended = self.ended.remove(id);
        if info.agent.is_empty() {
            // It has ended with this change or before it, or there was none.
            let had = had.map(|p| p.agent).filter(|a| !a.is_empty());
            info.agent = had.or(ended).unwrap_or_default();
        }
        if info.agent.is_empty() {
            self.early.insert(id.to_string(), change.clone());
        }
        info
    }
}

struct HookRunner {
    shared: Arc<(Mutex<usize>, Condvar)>,
    tx: Option<mpsc::Sender<Child>>,
    reaper: Option<thread::JoinHandle<()>>,
}

impl HookRunner {
    fn new() -> Self {
        let shared = Arc::new((Mutex::new(0usize), Condvar::new()));
        let (tx, rx) = mpsc::channel::<Child>();
        let shared_bg = Arc::clone(&shared);
        let reaper = thread::spawn(move || {
            let mut children: Vec<Child> = Vec::new();
            loop {
                if children.is_empty() {
                    match rx.recv() {
                        Ok(c) => children.push(c),
                        Err(_) => break,
                    }
                } else {
                    match rx.recv_timeout(Duration::from_millis(20)) {
                        Ok(c) => children.push(c),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {}
                    }
                }
                while let Ok(c) = rx.try_recv() {
                    children.push(c);
                }
                let mut exited = 0usize;
                children.retain_mut(|child| match child.try_wait() {
                    Ok(None) => true,
                    Ok(Some(_)) | Err(_) => {
                        exited += 1;
                        false
                    }
                });
                if exited > 0 {
                    let (lock, cvar) = &*shared_bg;
                    if let Ok(mut active) = lock.lock() {
                        *active = active.saturating_sub(exited);
                        cvar.notify_all();
                    }
                }
            }
        });
        Self {
            shared,
            tx: Some(tx),
            reaper: Some(reaper),
        }
    }

    fn spawn(&self, cmd_str: &str, envs: &[(&str, &str)]) {
        let Some(tx) = &self.tx else {
            return;
        };
        let (lock, cvar) = &*self.shared;
        let mut active = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        if *active >= MAX_HOOKS {
            eprintln!("lb: hook skipped ({MAX_HOOKS} hooks already running): {cmd_str}");
            return;
        }
        let mut cmd = shell_cmd(cmd_str);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        match cmd.spawn() {
            Ok(child) => {
                *active += 1;
                drop(active);
                if let Err(err) = tx.send(child) {
                    let mut child = err.0;
                    let _ = child.wait();
                    if let Ok(mut g) = lock.lock() {
                        *g = g.saturating_sub(1);
                        cvar.notify_all();
                    }
                }
            }
            Err(e) => {
                eprintln!("lb: hook failed to start ({cmd_str}): {e}");
            }
        }
    }

    fn drain(mut self, timeout: Duration) {
        self.tx.take();
        let (lock, cvar) = &*self.shared;
        let deadline = Instant::now() + timeout;
        let guard = match lock.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        let mut g = guard;
        while *g > 0 {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let (next_g, res) = match cvar.wait_timeout(g, rem) {
                Ok(pair) => pair,
                Err(e) => e.into_inner(),
            };
            g = next_g;
            if res.timed_out() {
                break;
            }
        }
        let finished = *g == 0;
        drop(g);
        if finished && let Some(handle) = self.reaper.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(unix)]
fn shell_cmd(cmd: &str) -> Command {
    let mut c = Command::new("/bin/sh");
    c.arg("-c").arg(cmd);
    c
}

#[cfg(windows)]
fn shell_cmd(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.arg("/C").arg(cmd);
    c
}

fn watch(
    ctx: &Ctx,
    on_waiting: Option<String>,
    on_failed: Option<String>,
    on_done: Option<String>,
    on_change: Option<String>,
    all: bool,
    count: Option<u64>,
) -> Result<i32> {
    if count == Some(0) {
        return Ok(0);
    }
    let mut sub = ctx.connect()?;
    sub.call(
        "events.subscribe",
        json!({ "kinds": ["pane.status", "state.changed"] }),
    )?;
    let mut info_conn = ctx.connect()?;
    let mut watched = Watched::default();
    if let Ok(st) = info_conn.call("state.get", json!({})) {
        watched.on_state(&st);
    }

    let hooks = HookRunner::new();
    let mut printed = 0u64;
    let mut next = VecDeque::new();

    loop {
        let Some((data, late)) = next.pop_front() else {
            let Some(msg) = sub.recv()? else { break };
            let Incoming::Json(mut v) = msg else {
                continue;
            };
            let data = v.get_mut("data").map(Value::take).unwrap_or_default();
            match v.get("event").and_then(Value::as_str) {
                Some("pane.status") => next.push_back((data, false)),
                Some("state.changed") => {
                    let changes = watched.on_state(&data);
                    next.extend(changes.into_iter().map(|c| (c, true)));
                }
                _ => {}
            }
            continue;
        };
        let data = &data;
        let pane_id = str_of(data, "pane");
        if pane_id.is_empty() {
            continue;
        }
        let state = data
            .pointer("/status/state")
            .and_then(Value::as_str)
            .unwrap_or("");
        let previous = data
            .pointer("/previous/state")
            .and_then(Value::as_str)
            .unwrap_or("");
        if state == previous {
            continue;
        }
        let info = if late {
            watched.panes.get(pane_id).cloned().unwrap_or_default()
        } else {
            // Asked every time: a pane gets another label, and what was true at the first event may not have
            // been all of it.
            let st = info_conn.call("state.get", json!({})).unwrap_or_default();
            let now = st.get("panes").and_then(|p| p.get(pane_id));
            watched.on_change(pane_id, now, data)
        };
        // With --all every change is told at once.
        let tell = if all { !late } else { !info.agent.is_empty() };
        if !tell {
            continue;
        }
        let reason = data
            .pointer("/status/reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let at = now_unix_s();

        let obj = json!({
            "pane": pane_id,
            "label": if info.label.is_empty() { Value::Null } else { json!(info.label) },
            "agent": if info.agent.is_empty() { Value::Null } else { json!(info.agent) },
            "state": state,
            "previous": previous,
            "reason": if reason.is_empty() { Value::Null } else { json!(reason) },
            "at": at,
        });
        {
            let mut o = std::io::stdout().lock();
            if ctx.g.json {
                serde_json::to_writer(&mut o, &obj)?;
                o.write_all(b"\n")?;
            } else {
                let mut line = format!("{} {pane_id}", crate::clock::hms(at));
                if !info.label.is_empty() {
                    line.push(' ');
                    line.push_str(&info.label);
                }
                if !info.agent.is_empty() {
                    line.push(' ');
                    line.push_str(&info.agent);
                }
                line.push_str(&format!(" {previous} -> {state}"));
                if !reason.is_empty() {
                    line.push_str(&format!(" ({reason})"));
                }
                line.push('\n');
                o.write_all(line.as_bytes())?;
            }
            o.flush()?;
        }

        let envs = [
            ("LB_PANE", pane_id),
            ("LB_LABEL", info.label.as_str()),
            ("LB_AGENT", info.agent.as_str()),
            ("LB_STATE", state),
            ("LB_PREVIOUS", previous),
            ("LB_REASON", reason),
            ("LB_TITLE", info.title.as_str()),
            ("LB_CWD", info.cwd.as_str()),
        ];
        if let Some(cmd) = &on_change {
            hooks.spawn(cmd, &envs);
        }
        match state {
            "waiting" => {
                if let Some(cmd) = &on_waiting {
                    hooks.spawn(cmd, &envs);
                }
            }
            "failed" => {
                if let Some(cmd) = &on_failed {
                    hooks.spawn(cmd, &envs);
                }
            }
            "done" => {
                if let Some(cmd) = &on_done {
                    hooks.spawn(cmd, &envs);
                }
            }
            _ => {}
        }

        printed += 1;
        if let Some(limit) = count
            && printed >= limit
        {
            break;
        }
    }

    hooks.drain(HOOK_DRAIN_TIMEOUT);
    Ok(0)
}

/// The permission prompt at the bottom of an agent's screen: the question (the last cue line, or
/// the question just above it, e.g. "Do you want ...?" above a "2. Yes, and allow ..." menu), the
/// non-blank lines right above it (the command or edit being asked about, up to 3), and what
/// follows (the choices), at most 20 lines. Without a cue: the last 8 non-empty lines.
pub(crate) fn extract_prompt(screen: &str) -> String {
    let mut lines: Vec<&str> = screen.lines().collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return String::new();
    }
    let lower: Vec<String> = lines.iter().map(|l| l.to_lowercase()).collect();
    let hit = lower
        .iter()
        .rposition(|l| ALL_CUES.iter().any(|cue| l.contains(cue)));
    let Some(hit) = hit else {
        let non_empty: Vec<&str> = lines.into_iter().filter(|l| !l.trim().is_empty()).collect();
        let start = non_empty.len().saturating_sub(PROMPT_NO_CUE_LINES);
        return non_empty[start..].join("\n");
    };
    let floor = hit.saturating_sub(PROMPT_SEARCH_UP);
    let question = (floor..=hit)
        .find(|&i| lines[i].trim_end().ends_with('?') || lower[i].contains("do you want"))
        .unwrap_or(hit);
    let mut start = question;
    while start > 0
        && question - start < PROMPT_CONTEXT_LINES
        && !lines[start - 1].trim().is_empty()
    {
        start -= 1;
    }
    let end = lines.len().min(start + PROMPT_MAX_LINES);
    lines[start..end].join("\n")
}

/// The question of a waiting pane in full, from where it begins, or all of the screen when nobody can say
/// where that is; and why something of it may be missing. Whoever answers has to have seen all of it.
fn whole_prompt(ask: &Value) -> Option<(String, Option<String>)> {
    let lines: Vec<&str> = ask["lines"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let from = ask["begins"].as_u64().unwrap_or(0) as usize;
    let text = lines.get(from..).unwrap_or(&lines).join("\n");
    let missing = ask["cut"].as_str().map(|why| {
        match why {
            "hidden" => "the agent left out some of the text",
            "size" => "the text is too long to pass on",
            _ => "the question may begin above the screen",
        }
        .to_string()
    });
    Some((text, missing))
}

/// The question of a waiting pane like [`whole_prompt`], from its row of `attention.list`. `None` for a
/// server from before 0.9, which does not read questions, and for a pane that only rang the bell.
fn asked(row: &Value) -> Option<(String, Option<String>)> {
    let nothing = |why: &str| Some((String::new(), Some(why.to_string())));
    if row["answered"] == true {
        nothing("it has got an answer, and has not gone on yet")
    } else if row["low"] == true {
        nothing("its pane is too low to show all of the question; make it higher, or answer there")
    } else if row["drawing"] == true {
        nothing("the program is still drawing its question")
    } else {
        whole_prompt(&row["ask"])
    }
}

/// A program that is drawing its question has done so in a moment, unless something moves beside it or the pane is too
/// low for it. If somebody typed just before, the server gives it 2 s to go on.
const DRAWN_AFTER: Duration = Duration::from_secs(3);

/// Collect waiting agent panes with their permission prompts (shared with `mcp.rs`).
pub(crate) fn pending(ctx: &Ctx) -> Result<Vec<Value>> {
    let mut conn = ctx.connect()?;
    let until = Instant::now() + DRAWN_AFTER;
    let (st, asks) = loop {
        let st = conn.call("state.get", json!({}))?;
        let asks = match conn.call("attention.list", json!({ "agents": true })) {
            Ok(v) => v,
            // A server from before 0.6.
            Err(e)
                if e.downcast_ref::<ServerError>()
                    .is_some_and(|se| se.code == "not_found") =>
            {
                json!({})
            }
            Err(e) => return Err(e),
        };
        let mut rows = asks["panes"].as_array().into_iter().flatten();
        if !rows.any(|r| r["drawing"] == true && r["low"] != true) || Instant::now() >= until {
            break (st, asks);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let ask_of = |id: &str| {
        let row = asks["panes"].as_array()?.iter().find(|r| r["pane"] == id)?;
        asked(row)
    };
    let mut items = Vec::new();
    for (id, p) in sorted_panes(&st) {
        if !is_agent_pane(p) {
            continue;
        }
        let (state, reason, since) = pane_status_fields(p);
        if state != "waiting" {
            continue;
        }
        let (prompt, missing) = match ask_of(id) {
            Some(p) => p,
            None => {
                let cap = match conn.call("pane.capture", json!({ "target": id, "lines": 40 })) {
                    Ok(v) => v,
                    Err(e)
                        if e.downcast_ref::<ServerError>()
                            .is_some_and(|se| se.code == "not_found") =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let text = extract_prompt(str_of(&cap, "text"));
                (text, Some("only its last lines are here".to_string()))
            }
        };
        items.push(json!({
            "pane": id,
            "label": p.get("label").cloned().unwrap_or(Value::Null),
            "agent": p.get("agent").cloned().unwrap_or(Value::Null),
            "reason": reason,
            "since": since,
            "prompt": prompt,
            "missing": missing,
        }));
    }
    Ok(items)
}

fn cmd_pending(ctx: &Ctx) -> Result<i32> {
    let items = pending(ctx)?;
    let payload = json!({ "pending": items });
    ctx.out(&payload, || {
        if items.is_empty() {
            return "no agent is waiting".to_string();
        }
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(str_of(item, "pane"));
            let label = str_of(item, "label");
            if !label.is_empty() {
                out.push(' ');
                out.push_str(label);
            }
            let agent = str_of(item, "agent");
            if !agent.is_empty() {
                out.push(' ');
                out.push_str(agent);
            }
            let reason = str_of(item, "reason");
            if !reason.is_empty() {
                out.push_str(&format!("  ({reason})"));
            }
            out.push('\n');
            let missing = str_of(item, "missing");
            if !missing.is_empty() {
                out.push_str(&if str_of(item, "prompt").is_empty() {
                    format!("  Nothing to answer: {missing}.\n")
                } else {
                    format!(
                        "  Not all of it is here: {missing}. Read it in the pane before you answer.\n"
                    )
                });
            }
            for line in str_of(item, "prompt").lines() {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    out.push_str("  ");
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out
    })?;
    Ok(0)
}

fn find_pane<'a>(state: &'a Value, target: &str) -> Option<(&'a str, &'a Value)> {
    let map = state.get("panes").and_then(Value::as_object)?;
    if let Some((k, v)) = map.get_key_value(target) {
        return Some((k.as_str(), v));
    }
    map.iter()
        .find(|(_, p)| p.get("label").and_then(Value::as_str) == Some(target))
        .map(|(k, v)| (k.as_str(), v))
}

fn answer(
    ctx: &Ctx,
    target: String,
    keys: String,
    enter: bool,
    raw: bool,
    force: bool,
) -> Result<i32> {
    let st = ctx.connect()?.call("state.get", json!({}))?;
    let (pane_id, pane) =
        find_pane(&st, &target).ok_or_else(|| anyhow!("no such pane: {target}"))?;
    let pane_id = pane_id.to_string();
    let (state, _, _) = pane_status_fields(pane);
    if !force && state != "waiting" {
        bail!("{pane_id} is {state}, not waiting; pass --force to send anyway");
    }
    let mut bytes = if raw {
        keys.into_bytes()
    } else {
        text::unescape(&keys)
    };
    if enter {
        bytes.push(b'\r');
    }
    let n = bytes.len();
    send_bytes(ctx, &pane_id, bytes)?;
    ctx.out(&json!({ "sent": n, "pane": pane_id }), || {
        format!("sent {n} bytes to {pane_id}")
    })?;
    Ok(0)
}

fn is_timeout_err(e: &anyhow::Error) -> bool {
    if let Some(io) = e.downcast_ref::<std::io::Error>() {
        return matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock);
    }
    if let Some(te) = e.downcast_ref::<tungstenite::Error>() {
        return matches!(
            te,
            tungstenite::Error::Io(io)
                if matches!(io.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
        );
    }
    false
}

fn emit_wait_result(ctx: &Ctx, pane_id: &str, state: &str, reason: Option<&str>) -> Result<i32> {
    let v = json!({
        "pane": pane_id,
        "state": state,
        "reason": reason,
    });
    ctx.out(&v, || state.to_string())?;
    Ok(0)
}

fn wait(ctx: &Ctx, target: String, states: Vec<String>, timeout: Option<f64>) -> Result<i32> {
    let wanted: Vec<String> = states
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if wanted.is_empty() {
        bail!("--state needs at least one state");
    }
    if let Some(bad) = wanted.iter().find(|s| {
        !matches!(
            s.as_str(),
            "idle" | "working" | "waiting" | "done" | "failed"
        )
    }) {
        bail!("unknown state {bad:?}: use idle, working, waiting, done or failed");
    }
    let deadline = match timeout {
        Some(t) if t.is_nan() => bail!("invalid timeout"),
        Some(t) if t <= 0.0 => Some(Instant::now()),
        Some(t) => Some(Instant::now() + Duration::from_secs_f64(t.min(1e7))),
        None => None,
    };

    // Subscribe FIRST, then read current state so no transition can slip between the two.
    let mut sub = ctx.connect()?;
    sub.call(
        "events.subscribe",
        json!({ "kinds": ["pane.status", "state.changed"] }),
    )?;
    let st = sub.call("state.get", json!({}))?;
    let (pane_id, pane) = match find_pane(&st, &target) {
        Some((id, p)) => (id.to_string(), p),
        None => {
            eprintln!("lb: no such pane: {target}");
            return Ok(1);
        }
    };
    let (cur_state, cur_reason, _) = pane_status_fields(pane);
    if wanted.iter().any(|w| w == cur_state) {
        return emit_wait_result(ctx, &pane_id, cur_state, cur_reason.as_deref());
    }

    loop {
        if let Some(dl) = deadline {
            let Some(rem) = dl.checked_duration_since(Instant::now()) else {
                eprintln!("lb: timed out waiting for {pane_id}");
                return Ok(124);
            };
            if rem.is_zero() {
                eprintln!("lb: timed out waiting for {pane_id}");
                return Ok(124);
            }
            let _ = sub.set_read_timeout(Some(rem));
        }

        let msg = match sub.recv() {
            Ok(Some(m)) => m,
            Ok(None) => {
                eprintln!("lb: server closed the connection while waiting for {pane_id}");
                return Ok(1);
            }
            Err(e) if is_timeout_err(&e) => {
                eprintln!("lb: timed out waiting for {pane_id}");
                return Ok(124);
            }
            Err(e) => return Err(e),
        };

        let Incoming::Json(v) = msg else {
            continue;
        };
        let event = v.get("event").and_then(Value::as_str);
        let Some(data) = v.get("data") else {
            continue;
        };
        match event {
            Some("pane.status") if str_of(data, "pane") == pane_id => {
                let s = data
                    .pointer("/status/state")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let r = data.pointer("/status/reason").and_then(Value::as_str);
                if wanted.iter().any(|w| w == s) {
                    return emit_wait_result(ctx, &pane_id, s, r);
                }
            }
            Some("state.changed") => match data.get("panes").and_then(|ps| ps.get(&pane_id)) {
                None => {
                    eprintln!("lb: {pane_id} closed");
                    return Ok(1);
                }
                Some(p) => {
                    let (s, r, _) = pane_status_fields(p);
                    if wanted.iter().any(|w| w == s) {
                        return emit_wait_result(ctx, &pane_id, s, r.as_deref());
                    }
                }
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(name: &str) -> Kind {
        Kind::known(name).unwrap()
    }

    #[test]
    fn prompts_starting_with_a_dash_stay_prompts() {
        let extra = vec!["--model".to_string(), "opus".to_string()];
        let (cmd, _, _) =
            build_spawn_cmd(&kind("claude"), None, &extra, Some("--help me")).unwrap();
        assert_eq!(cmd, ["claude", "--model", "opus", "--", "--help me"]);
        let (cmd, _, _) = build_spawn_cmd(&kind("codex"), None, &[], Some("-v is broken")).unwrap();
        assert_eq!(cmd, ["codex", "--", "-v is broken"]);
        let (cmd, _, _) = build_spawn_cmd(&kind("gemini"), None, &[], Some("--yolo")).unwrap();
        assert_eq!(cmd, ["gemini", "--prompt-interactive=--yolo"]);
        let (cmd, _, _) = build_spawn_cmd(&kind("agy"), None, &[], Some("-x")).unwrap();
        assert_eq!(cmd, ["agy", "--prompt-interactive=-x"]);
        // A plain prompt keeps the old shape.
        let (cmd, _, _) = build_spawn_cmd(&kind("claude"), None, &[], Some("fix -v")).unwrap();
        assert_eq!(cmd, ["claude", "fix -v"]);
    }

    #[test]
    fn spawn_accepts_a_dashed_prompt_and_extra_args_after_double_dash() {
        use clap::Parser;
        #[derive(Parser)]
        struct T {
            #[command(subcommand)]
            cmd: AgentCmd,
        }
        let t = T::try_parse_from([
            "agent", "spawn", "claude", "--prompt", "-v fails", "--", "--model", "opus",
        ])
        .unwrap();
        let AgentCmd::Spawn { prompt, args, .. } = t.cmd else {
            panic!("not spawn");
        };
        assert_eq!(prompt.as_deref(), Some("-v fails"));
        assert_eq!(args, ["--model", "opus"]);
    }

    /// The server may see that a typed agent is gone before or after it tells the end of its command.
    #[test]
    fn watch_gives_the_end_of_a_command_to_the_agent_that_ended_in_it() {
        let pane = |agent: Option<&str>, state: &str| json!({ "agent": agent, "status": { "state": state } });
        let all = |p: &Value| json!({ "panes": { "p1": p } });
        let change = |from: &str, to: &str| json!({ "pane": "p1", "status": { "state": to }, "previous": { "state": from } });
        let begins = |w: &mut Watched| {
            let info = w.on_change(
                "p1",
                Some(&pane(None, "working")),
                &change("done", "working"),
            );
            assert_eq!(info.agent, "", "nothing is known of an agent yet");
        };
        let ends =
            |w: &mut Watched, now: &Value| w.on_change("p1", Some(now), &change("working", "done"));

        let mut w = Watched::default();
        for gone_first in [true, false, true] {
            begins(&mut w);
            assert_eq!(w.on_state(&all(&pane(Some("claude"), "working"))).len(), 1);
            if gone_first {
                assert!(w.on_state(&all(&pane(None, "working"))).is_empty());
                assert!(w.on_state(&all(&pane(None, "working"))).is_empty());
                assert_eq!(ends(&mut w, &pane(None, "done")).agent, "claude");
            } else {
                assert_eq!(ends(&mut w, &pane(Some("claude"), "done")).agent, "claude");
            }
            assert!(w.on_state(&all(&pane(None, "done"))).is_empty());
            // The next command is nobody's.
            begins(&mut w);
            assert_eq!(ends(&mut w, &pane(None, "done")).agent, "");
        }

        // Another one that begins in the same line has an end of its own.
        w.on_state(&all(&pane(Some("claude"), "working")));
        w.on_state(&all(&pane(None, "working")));
        w.on_state(&all(&pane(Some("codex"), "working")));
        assert_eq!(ends(&mut w, &pane(None, "done")).agent, "codex");
        // One whose pane is closed has none.
        w.on_state(&all(&pane(Some("claude"), "working")));
        w.on_state(&json!({ "panes": {} }));
        assert!(w.ended.is_empty());
    }

    #[test]
    fn rules_all_kinds_without_prompt() {
        let cases = [
            (
                kind("claude"),
                &["claude"][..],
                &["claude", "--continue"][..],
                "claude",
            ),
            (
                kind("codex"),
                &["codex"][..],
                &["codex", "resume", "--last"][..],
                "codex",
            ),
            (
                kind("gemini"),
                &["gemini"][..],
                &["gemini", "--resume", "latest"][..],
                "gemini",
            ),
            (
                kind("agy"),
                &["agy"][..],
                &["agy", "--continue"][..],
                "gemini",
            ),
        ];
        for (kind, exp_cmd, exp_res, exp_agent) in cases {
            let (cmd, res, agent) = build_spawn_cmd(&kind, None, &[], None).unwrap();
            assert_eq!(cmd, exp_cmd, "cmd for {kind:?}");
            assert_eq!(res, exp_res, "resume for {kind:?}");
            assert_eq!(agent, exp_agent, "agent for {kind:?}");
        }
    }

    #[test]
    fn rules_all_kinds_with_prompt_and_extra_args() {
        let extra = vec!["--model".to_string(), "opus".to_string()];

        let (cmd, res, agent) =
            build_spawn_cmd(&kind("claude"), None, &extra, Some("fix tests")).unwrap();
        assert_eq!(cmd, ["claude", "--model", "opus", "fix tests"]);
        assert_eq!(res, ["claude", "--model", "opus", "--continue"]);
        assert_eq!(agent, "claude");

        let (cmd, res, agent) =
            build_spawn_cmd(&kind("codex"), None, &extra, Some("fix tests")).unwrap();
        assert_eq!(cmd, ["codex", "--model", "opus", "fix tests"]);
        assert_eq!(res, ["codex", "--model", "opus", "resume", "--last"]);
        assert_eq!(agent, "codex");

        let (cmd, res, agent) =
            build_spawn_cmd(&kind("gemini"), None, &extra, Some("fix tests")).unwrap();
        assert_eq!(cmd, ["gemini", "--model", "opus", "-i", "fix tests"]);
        assert_eq!(res, ["gemini", "--model", "opus", "--resume", "latest"]);
        assert_eq!(agent, "gemini");

        let (cmd, res, agent) =
            build_spawn_cmd(&kind("agy"), Some("/opt/my-agy"), &extra, Some("go")).unwrap();
        assert_eq!(cmd, ["/opt/my-agy", "--model", "opus", "-i", "go"]);
        assert_eq!(res, ["/opt/my-agy", "--model", "opus", "--continue"]);
        assert_eq!(agent, "gemini");
    }

    /// What `agents` in init.lua says, from the settings to the command line.
    #[test]
    fn agents_of_the_user() {
        let settings = json!({ "agents": {
            "opencode": { "prompt": "--prompt", "resume": ["--continue"] },
            "goose": { "command": ["goose", "run", "-s"], "prompt": "-t" },
            "amp": { "command": ["/opt/amp"] },
            "Bad": {}, "broken": { "prompt": 1 },
        } });
        let own = |name: &str| kind_in(&settings, name).unwrap();
        let extra = ["--model".to_string(), "x".into()];
        let (cmd, res, agent) =
            build_spawn_cmd(&own("opencode"), None, &extra, Some("fix it")).unwrap();
        assert_eq!(cmd, ["opencode", "--model", "x", "--prompt", "fix it"]);
        assert_eq!(res, ["opencode", "--model", "x", "--continue"]);
        assert_eq!(agent, "other");
        let (cmd, ..) = build_spawn_cmd(&own("opencode"), None, &[], Some("--help")).unwrap();
        assert_eq!(cmd, ["opencode", "--prompt=--help"]);
        let (cmd, res, _) =
            build_spawn_cmd(&own("goose"), Some("/x/goose"), &[], Some("go")).unwrap();
        assert_eq!(cmd, ["/x/goose", "run", "-s", "-t", "go"]);
        assert_eq!(
            res,
            ["/x/goose", "run", "-s"],
            "the prompt is not sent twice"
        );
        // A short option gives no way to say that what follows is no option.
        let e = build_spawn_cmd(&own("goose"), None, &[], Some("-x")).unwrap_err();
        assert!(e.to_string().contains("as an option after -t"), "{e}");
        let (cmd, ..) = build_spawn_cmd(&own("amp"), None, &[], Some("-x")).unwrap();
        assert_eq!(cmd, ["/opt/amp", "--", "-x "], "no subcommand either");

        let e = kind_in(&settings, "nobody").unwrap_err().to_string();
        assert!(
            e.contains("there are claude, codex, gemini, agy, amp, broken, goose, opencode"),
            "{e}"
        );
        let e = kind_in(&settings, "broken").unwrap_err().to_string();
        assert!(e.starts_with("setting agents.broken: prompt"), "{e}");
        assert!(kind_in(&json!({}), "nobody").is_err());
    }

    #[test]
    fn a_prompt_is_passed_on_in_full() {
        let lines: Vec<String> = (0..60).map(|i| format!("step {i}")).collect();
        let ask = json!({ "lines": lines, "begins": 10 });
        let (text, missing) = whole_prompt(&ask).unwrap();
        assert!(text.starts_with("step 10\n") && text.ends_with("step 59"));
        assert_eq!((text.lines().count(), missing), (50, None));
        // Where it begins is not known: all of it, and a warning when there may be more.
        let ask = json!({ "lines": ["a", "b"], "cut": "above" });
        let (text, missing) = whole_prompt(&ask).unwrap();
        assert_eq!(text, "a\nb");
        assert!(missing.unwrap().contains("above the screen"));
        assert_eq!(whole_prompt(&Value::Null), None);
        // Nothing to answer from here, and why.
        for (row, why) in [
            (json!({ "answered": true }), "has got an answer"),
            (json!({ "drawing": true }), "still drawing"),
            (json!({ "drawing": true, "low": true }), "too low"),
        ] {
            let (text, missing) = asked(&row).unwrap();
            assert!(text.is_empty() && missing.unwrap().contains(why), "{row}");
        }
        assert_eq!(asked(&json!({ "pane": "p1" })), None);
        assert_eq!(asked(&json!({ "ask": ask })), whole_prompt(&ask));
    }

    #[test]
    fn extract_prompt_claude_style() {
        let screen = "\
Working on src/main.rs
Reading file...

Edit src/main.rs
  - old
  + new

Do you want to make this edit to src/main.rs?
❯ 1. Yes
  2. Yes, and don't ask again
  3. No

   
";
        assert_eq!(
            extract_prompt(screen),
            "Do you want to make this edit to src/main.rs?\n❯ 1. Yes\n  2. Yes, and don't ask again\n  3. No"
        );
    }

    #[test]
    fn extract_prompt_codex_style() {
        let screen = "\
Running build check
Command: cargo test
Allow command? [y/n]
";
        assert_eq!(
            extract_prompt(screen),
            "Running build check\nCommand: cargo test\nAllow command? [y/n]"
        );
        // A menu whose options contain cue words starts at the question above them.
        let claude = "Bash command\n  rm -rf build\n\nDo you want to proceed?\n\u{276f} 1. Yes\n  2. Yes, and allow all edits\n  3. No\n";
        assert_eq!(
            extract_prompt(claude),
            "Do you want to proceed?\n\u{276f} 1. Yes\n  2. Yes, and allow all edits\n  3. No"
        );
        let ctx = "Bash command\n  rm -rf build\nDo you want to proceed?\n  1. Yes\n";
        assert_eq!(
            extract_prompt(ctx),
            "Bash command\n  rm -rf build\nDo you want to proceed?\n  1. Yes"
        );
    }

    #[test]
    fn extract_prompt_no_cue_last_8_non_empty() {
        let screen = "\
line 1
line 2

line 3
line 4
line 5
line 6
line 7
line 8
line 9
line 10

";
        assert_eq!(
            extract_prompt(screen),
            "line 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10"
        );
    }

    #[test]
    fn extract_prompt_caps_at_20_lines() {
        let mut lines = vec!["Do you want to run this command?".to_string()];
        for i in 1..=25 {
            lines.push(format!("detail {i}"));
        }
        let screen = lines.join("\n");
        let out = extract_prompt(&screen);
        assert_eq!(out.lines().count(), 20);
        assert!(out.starts_with("Do you want to run this command?"));
    }

    #[test]
    fn cwd_shorten() {
        assert_eq!(shorten_cwd("/Users/alice", Some("/Users/alice")), "~");
        assert_eq!(
            shorten_cwd("/Users/alice/work", Some("/Users/alice")),
            "~/work"
        );
        assert_eq!(
            shorten_cwd("/Users/alice2/work", Some("/Users/alice")),
            "/Users/alice2/work"
        );
        assert_eq!(shorten_cwd("/tmp/x", None), "/tmp/x");
    }
}
