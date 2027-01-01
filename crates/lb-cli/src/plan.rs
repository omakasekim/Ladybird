//! `lb plan`: run a DAG of tasks (shell commands or coding agents) in panes, as their
//! dependencies finish (v0.3, orchestrate).
//!
//! A plan is a TOML file (docs/plans.md). The runner is this CLI process, not the server: it
//! polls `state.get` (cheap on the local socket), starts ready tasks with `run`, judges each
//! finished task by its success criteria, retries, and writes its whole state after every change
//! to `$LADYBIRD_HOME/plans/<id>.json` (atomic rename). So:
//! - `lb plan status` reads the file and needs no server;
//! - `lb plan cancel` drops a `<id>.cancel` file the runner picks up (or cleans up itself when
//!   the runner is gone);
//! - `lb plan resume <id>` continues a plan whose runner died, and a runner notices a server
//!   restart (new `server.info` pid/started_at): agent panes come back through their resume rule
//!   and are still watched, command panes come back as shells, so those tasks run again (not
//!   counted as a retry).
//!
//! Hooks are shell commands given on the command line (`--on-task`, `--on-done`), like
//! `lb agent watch`. There is no runtime.

use crate::worktree::{self, Worktree};
use crate::{Ctx, agent};
use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Args, Subcommand};
use lb_common::clock::{Reading, Stamp};
use lb_common::worktree as wt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_TASKS: usize = 256;
const MAX_RETRIES: u32 = 100;
const DEFAULT_PARALLEL: usize = 8;
const TICK: Duration = Duration::from_millis(200);
/// How long the runner keeps trying to reach a restarting server before it gives up.
const RECONNECT_FOR: Duration = Duration::from_secs(120);
const DEFAULT_REGEX_LINES: u64 = 200;
const TAIL_LINES: u64 = 20;
const MAX_PLAN_BYTES: u64 = 1024 * 1024;

// ------------------------------------------------------------------ CLI

#[derive(Subcommand)]
pub enum PlanCmd {
    /// Run a plan file: tasks start in panes as their dependencies succeed.
    Run(RunArgs),
    /// Show a plan's tasks (default: the newest plan). --watch refreshes until it ends.
    Status {
        id: Option<String>,
        /// Redraw every second until the plan finishes.
        #[arg(long, short)]
        watch: bool,
    },
    /// List plans in $LADYBIRD_HOME/plans.
    #[command(alias = "list")]
    Ls,
    /// Cancel a running plan: running task panes are closed, pending tasks never start.
    Cancel { id: Option<String> },
    /// Continue a plan whose runner stopped (server restart, reboot, killed runner).
    Resume {
        id: String,
        /// Run in the background (output in plans/<id>.log).
        #[arg(long, short)]
        detach: bool,
    },
}

#[derive(Args)]
pub struct RunArgs {
    /// The plan (TOML).
    pub file: PathBuf,
    /// Run in the background and print the plan id (output in plans/<id>.log).
    #[arg(long, short)]
    pub detach: bool,
    /// Validate and print the start order without running anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Shell command run when a task ends (env: LB_PLAN LB_TASK LB_STATE LB_PANE LB_LABEL
    /// LB_EXIT LB_REASON LB_ATTEMPT).
    #[arg(long, value_name = "CMD")]
    pub on_task: Option<String>,
    /// Shell command run when the plan ends (env: LB_PLAN LB_STATE).
    #[arg(long, value_name = "CMD")]
    pub on_done: Option<String>,
}

pub fn run(ctx: &Ctx, cmd: PlanCmd) -> Result<i32> {
    match cmd {
        PlanCmd::Run(a) => {
            let text = read_limited(&a.file)?;
            let base = a
                .file
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            let base = if base.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                base
            };
            let base = std::fs::canonicalize(&base).unwrap_or(base);
            let stem = a
                .file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "plan".into());
            let file = parse(&text)?;
            let mut plan = resolve(file, &base, &stem)?;
            if a.dry_run {
                let order = levels(&plan.tasks)?;
                let v = json!({ "name": plan.name, "levels": order });
                ctx.out(&v, || {
                    order
                        .iter()
                        .enumerate()
                        .map(|(i, l)| format!("{}: {}", i + 1, l.join(" ")))
                        .collect::<Vec<_>>()
                        .join("\n")
                })?;
                return Ok(0);
            }
            prepare_runbooks(ctx, &mut plan, true)?;
            let hooks = Hooks {
                on_task: a.on_task,
                on_done: a.on_done,
            };
            let st = create_state(ctx, plan, hooks, Some(a.file.to_string_lossy().into()))?;
            if a.detach {
                let id = st.id.clone();
                detach(ctx, &id)?;
                let v = json!({ "id": id, "state": "running", "detached": true });
                ctx.out(&v, || id.clone())?;
                return Ok(0);
            }
            run_loop(ctx, &st.id, true)
        }
        PlanCmd::Resume { id, detach: d } => {
            let st = resumable(ctx, &id)?;
            if st.state.is_terminal() {
                ctx.out(&json!(st), || render(&st, &lb_common::clock::now()))?;
                return Ok(st.exit_code());
            }
            if d {
                detach(ctx, &id)?;
                ctx.out(&json!({ "id": id, "detached": true }), || id.clone())?;
                return Ok(0);
            }
            run_loop(ctx, &id, true)
        }
        PlanCmd::Status { id, watch } => {
            let id = match id {
                Some(i) => i,
                None => newest(ctx)?.ok_or_else(|| anyhow!("no plans yet"))?,
            };
            loop {
                let st = load(ctx, &id)?;
                let dead_runner = !st.state.is_terminal() && !runner_alive(ctx, &st);
                if watch && !ctx_json(ctx) && std::io::stdout().is_terminal() {
                    print!("\x1b[H\x1b[2J");
                }
                let mut v = json!(st);
                v["runner_alive"] = json!(!dead_runner && !st.state.is_terminal());
                ctx.out(&v, || {
                    let mut s = render(&st, &lb_common::clock::now());
                    if dead_runner {
                        s.push_str(&format!(
                            "runner is not running: lb plan resume {}\n",
                            st.id
                        ));
                    }
                    s
                })?;
                if !watch || st.state.is_terminal() || dead_runner {
                    return Ok(0);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        PlanCmd::Ls => {
            let mut all: Vec<PlanState> = list_ids(ctx)?
                .into_iter()
                .filter_map(|id| load(ctx, &id).ok())
                .collect();
            all.sort_by(|a, b| a.created_at.total_cmp(&b.created_at));
            let rows: Vec<Value> = all
                .iter()
                .map(|p| {
                    json!({
                        "id": p.id, "name": p.name, "state": p.state,
                        "tasks": p.tasks.len(),
                        "succeeded": p.count(TaskState::Succeeded),
                        "created_at": p.created_at,
                    })
                })
                .collect();
            let v = json!({ "plans": rows });
            ctx.out(&v, || {
                if all.is_empty() {
                    return "no plans".into();
                }
                all.iter()
                    .map(|p| {
                        format!(
                            "{:<24} {:<10} {}/{}",
                            p.id,
                            p.state.as_str(),
                            p.count(TaskState::Succeeded),
                            p.tasks.len()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
            Ok(0)
        }
        PlanCmd::Cancel { id } => {
            let id = match id {
                Some(i) => i,
                None => newest(ctx)?.ok_or_else(|| anyhow!("no plans yet"))?,
            };
            let st = cancel(ctx, &id)?;
            ctx.out(&json!(st), || format!("{} {}", st.id, st.state.as_str()))?;
            Ok(0)
        }
    }
}

fn ctx_json(ctx: &Ctx) -> bool {
    ctx.json_mode()
}

/// Inline plan text (MCP `plan_run`) has the same 1 MiB cap as a plan file.
fn check_plan_size(text: &str) -> Result<()> {
    if text.len() as u64 > MAX_PLAN_BYTES {
        bail!("plan text is larger than 1 MiB");
    }
    Ok(())
}

/// Read a plan or prompt file, at most 1 MiB (also MCP `plan_run {path}`).
pub(crate) fn read_limited(p: &Path) -> Result<String> {
    use std::io::Read;
    let f = std::fs::File::open(p).with_context(|| format!("opening {}", p.display()))?;
    let mut s = String::new();
    f.take(MAX_PLAN_BYTES + 1)
        .read_to_string(&mut s)
        .with_context(|| format!("reading {}", p.display()))?;
    if s.len() as u64 > MAX_PLAN_BYTES {
        bail!("{} is larger than 1 MiB", p.display());
    }
    Ok(s)
}

// ------------------------------------------------------------------ plan file

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct PlanFile {
    pub name: Option<String>,
    pub max_parallel: Option<usize>,
    pub session: Option<String>,
    pub cwd: Option<String>,
    pub split: Option<String>,
    #[serde(default)]
    pub close_on_success: bool,
    #[serde(rename = "task", alias = "tasks", default)]
    pub tasks: Vec<TaskFile>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum CommandSpec {
    Line(String),
    Argv(Vec<String>),
}

#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum WorktreeSpec {
    On(bool),
    Named(String),
}

#[derive(Deserialize, Debug, Clone)]
#[serde(untagged)]
pub enum Codes {
    One(i32),
    Many(Vec<i32>),
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct SuccessFile {
    pub exit_code: Option<Codes>,
    pub regex: Option<String>,
    /// Lines searched by `regex` when the pane has no command blocks (default 200).
    pub lines: Option<u64>,
    pub status: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct TaskFile {
    pub id: String,
    pub label: Option<String>,
    pub command: Option<CommandSpec>,
    pub agent: Option<String>,
    pub prompt: Option<String>,
    pub prompt_file: Option<String>,
    pub bin: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub worktree: Option<WorktreeSpec>,
    /// Seconds.
    pub timeout: Option<f64>,
    #[serde(default)]
    pub retries: u32,
    pub success: Option<SuccessFile>,
    /// A Markdown runbook (relative to the plan file) run inline in the task pane.
    pub runbook: Option<String>,
    /// `{{var}}` values for the runbook.
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

pub fn parse(text: &str) -> Result<PlanFile> {
    toml::from_str(text).map_err(|e| anyhow!("plan: {e}"))
}

// ------------------------------------------------------------------ resolved plan / state

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Success {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct TaskSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// `Some("")`: named after the plan and task. (The created worktree is `Task.worktree`.)
    #[serde(
        rename = "worktree_name",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<f64>,
    #[serde(default)]
    pub retries: u32,
    pub success: Success,
    /// The runbook (absolute) of a runbook task; `command` is filled in by [`prepare_runbooks`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runbook: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
}

pub struct Plan {
    pub name: String,
    pub max_parallel: usize,
    pub session: Option<String>,
    pub split: String,
    pub close_on_success: bool,
    pub tasks: Vec<TaskSpec>,
}

fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !s.starts_with(['.', '-'])
}

fn join_dir(base: &Path, rel: Option<&str>) -> PathBuf {
    match rel {
        None => base.to_path_buf(),
        Some(r) => {
            let r = if let Some(rest) = r.strip_prefix("~/")
                && let Some(h) = std::env::var_os("HOME")
            {
                PathBuf::from(h).join(rest)
            } else {
                PathBuf::from(r)
            };
            if r.is_absolute() { r } else { base.join(r) }
        }
    }
}

/// Validate a parsed plan and resolve paths against the plan file's directory.
pub fn resolve(f: PlanFile, base: &Path, stem: &str) -> Result<Plan> {
    // At most 59 chars, so a taken id's `-9999` suffix still passes `valid_id` (64).
    let mut name = worktree::sanitize_name(f.name.as_deref().unwrap_or(stem));
    if name.len() > 59 {
        name = worktree::sanitize_name(&name[..59]);
    }
    if f.tasks.is_empty() {
        bail!("plan has no [[task]]");
    }
    if f.tasks.len() > MAX_TASKS {
        bail!("plan has more than {MAX_TASKS} tasks");
    }
    let split = f.split.unwrap_or_else(|| "tab".into());
    if !matches!(split.as_str(), "tab" | "right" | "left" | "below" | "above") {
        bail!("split must be tab, right, left, below or above");
    }
    let plan_cwd = join_dir(base, f.cwd.as_deref());
    let mut seen = HashSet::new();
    let mut tasks = Vec::new();
    for t in f.tasks {
        let id = t.id.clone();
        if !valid_id(&id) {
            bail!("task id {id:?}: use letters, digits, _ - . (at most 64)");
        }
        if !seen.insert(id.clone()) {
            bail!("duplicate task id {id:?}");
        }
        if t.runbook.is_some() && (t.command.is_some() || t.agent.is_some()) {
            bail!("task {id}: give one of command, agent or runbook");
        }
        if t.runbook.is_none() && !t.vars.is_empty() {
            bail!("task {id}: vars are for runbook tasks");
        }
        let command = match (&t.command, &t.agent) {
            (Some(_), Some(_)) => bail!("task {id}: give command or agent, not both"),
            (None, None) if t.runbook.is_some() => None,
            (None, None) => bail!("task {id}: needs command or agent (or runbook)"),
            (Some(CommandSpec::Line(l)), None) if l.trim().is_empty() => {
                bail!("task {id}: empty command")
            }
            (Some(CommandSpec::Argv(v)), None) if v.is_empty() => {
                bail!("task {id}: empty command")
            }
            (Some(CommandSpec::Line(l)), None) => Some(json!(l)),
            (Some(CommandSpec::Argv(v)), None) => Some(json!(v)),
            (None, Some(a)) => {
                if !lb_common::agents::is_name(a) {
                    bail!(
                        "task {id}: agent must be claude, codex, gemini, agy or one of your own (`agents` in init.lua)"
                    );
                }
                None
            }
        };
        if t.agent.is_none() && (t.prompt.is_some() || t.prompt_file.is_some() || t.bin.is_some()) {
            bail!("task {id}: prompt, prompt_file and bin are for agent tasks");
        }
        let prompt = match (t.prompt, t.prompt_file) {
            (Some(_), Some(_)) => bail!("task {id}: prompt or prompt_file, not both"),
            (Some(p), None) => Some(p),
            (None, Some(pf)) => {
                let p = join_dir(base, Some(&pf));
                Some(read_limited(&p)?.trim_end_matches(['\r', '\n']).to_string())
            }
            (None, None) => None,
        };
        if t.retries > MAX_RETRIES {
            bail!("task {id}: retries is at most {MAX_RETRIES}");
        }
        if let Some(to) = t.timeout
            && !(to > 0.0 && to.is_finite())
        {
            bail!("task {id}: timeout must be a positive number of seconds");
        }
        let s = t.success.unwrap_or_default();
        if let Some(r) = &s.regex {
            regex::Regex::new(r).map_err(|e| anyhow!("task {id}: bad regex: {e}"))?;
        }
        if let Some(st) = &s.status
            && !matches!(st.as_str(), "done" | "failed" | "waiting" | "idle")
        {
            bail!("task {id}: success.status must be done, failed, waiting or idle");
        }
        let mut success = Success {
            exit_code: s.exit_code.map(|c| match c {
                Codes::One(c) => vec![c],
                Codes::Many(v) => v,
            }),
            regex: s.regex,
            lines: s.lines,
            status: s.status,
        };
        if success.exit_code.is_none() && success.regex.is_none() && success.status.is_none() {
            if t.agent.is_some() {
                success.status = Some("done".into());
            } else {
                success.exit_code = Some(vec![0]);
            }
        }
        let worktree = match t.worktree {
            None | Some(WorktreeSpec::On(false)) => None,
            Some(WorktreeSpec::On(true)) => Some(String::new()),
            Some(WorktreeSpec::Named(n)) => Some(worktree::sanitize_name(&n)),
        };
        let label = match t.label {
            Some(l) if !l.is_empty() => {
                if lb_proto::model::pane_number(&l).is_some() {
                    bail!("task {id}: a label may not look like a pane id");
                }
                l
            }
            _ => String::new(), // filled in with the plan id
        };
        tasks.push(TaskSpec {
            id,
            label,
            command,
            agent: t.agent,
            prompt,
            bin: t.bin,
            args: t.args,
            cwd: join_dir(&plan_cwd, t.cwd.as_deref())
                .to_string_lossy()
                .into_owned(),
            env: t.env,
            depends_on: t.depends_on,
            worktree,
            timeout: t.timeout,
            retries: t.retries,
            success,
            runbook: t
                .runbook
                .as_deref()
                .map(|r| join_dir(base, Some(r)).to_string_lossy().into_owned()),
            vars: t.vars,
        });
    }
    for t in &tasks {
        for d in &t.depends_on {
            if d == &t.id {
                bail!("task {} depends on itself", t.id);
            }
            if !seen.contains(d) {
                bail!("task {} depends on unknown task {d:?}", t.id);
            }
        }
    }
    levels(&tasks)?;
    Ok(Plan {
        name,
        max_parallel: f.max_parallel.unwrap_or(DEFAULT_PARALLEL).clamp(1, 64),
        session: f.session,
        split,
        close_on_success: f.close_on_success,
        tasks,
    })
}

/// Turn each runbook task into the command that runs it (`lb runbook --inline`, pinned to the
/// bytes the user approved). An untrusted runbook is shown and confirmed at a terminal when
/// `interactive`, else refused.
pub fn prepare_runbooks(ctx: &Ctx, plan: &mut Plan, interactive: bool) -> Result<()> {
    let home = ctx.home()?;
    for t in &mut plan.tasks {
        if let Some(rb) = &t.runbook {
            let cmd = crate::runbook::plan_command(&home, Path::new(rb), &t.vars, interactive)
                .with_context(|| format!("task {}", t.id))?;
            t.command = Some(json!(cmd));
        }
    }
    Ok(())
}

/// Topological levels (Kahn); an error names the tasks on a cycle.
pub fn levels(tasks: &[TaskSpec]) -> Result<Vec<Vec<String>>> {
    let mut indeg: HashMap<&str, usize> = tasks
        .iter()
        .map(|t| (t.id.as_str(), t.depends_on.len()))
        .collect();
    let mut out = Vec::new();
    let mut done: HashSet<&str> = HashSet::new();
    while done.len() < tasks.len() {
        let level: Vec<&str> = tasks
            .iter()
            .map(|t| t.id.as_str())
            .filter(|id| !done.contains(id) && indeg[id] == 0)
            .collect();
        if level.is_empty() {
            let mut cyc: Vec<&str> = tasks
                .iter()
                .map(|t| t.id.as_str())
                .filter(|id| !done.contains(id))
                .collect();
            cyc.sort_unstable();
            bail!("dependency cycle among: {}", cyc.join(", "));
        }
        for id in &level {
            done.insert(id);
        }
        for t in tasks {
            let n = t
                .depends_on
                .iter()
                .filter(|d| level.contains(&d.as_str()))
                .count();
            if let Some(v) = indeg.get_mut(t.id.as_str()) {
                *v -= n.min(*v);
            }
        }
        out.push(level.into_iter().map(String::from).collect());
    }
    Ok(out)
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl TaskState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
    fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PlanStateKind {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl PlanStateKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
    fn is_terminal(self) -> bool {
        self != Self::Running
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Attempt {
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Task {
    #[serde(flatten)]
    pub spec: TaskSpec,
    pub state: TaskState,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<f64>,
    /// The start on a clock that nobody can set, for the time limit and the times shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Stamp>,
    /// The same in the runner that has the task.
    #[serde(skip)]
    since: Option<Instant>,
    /// Seconds it ran, on the same clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Worktree>,
    /// Saved before the pane is opened: a runner that is killed right then finds it again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starting: bool,
    /// Failed attempts that were retried, and server-restart reruns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Attempt>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct Hooks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_done: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PlanState {
    pub version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub state: PlanStateKind,
    pub created_at: f64,
    /// `created_at` on a clock that nobody can set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Stamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<f64>,
    /// Seconds from the start to the end, on the same clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_pid: Option<u32>,
    /// `pid:started_at` of the server the running panes live on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub max_parallel: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub split: String,
    #[serde(default)]
    pub close_on_success: bool,
    #[serde(default)]
    pub hooks: Hooks,
    /// The pane `lb plan run` was started from (parent in the session tree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pane: Option<String>,
    pub tasks: Vec<Task>,
}

/// Seconds since a start. The computer's clock is asked only when there is nothing better: for a
/// start saved before 0.9, or when the computer was restarted since.
fn passed(start: Option<&Stamp>, at: f64, now: &Reading) -> f64 {
    start
        .and_then(|s| s.seconds(now))
        .unwrap_or(now.wall_ms as f64 / 1000.0 - at)
}

impl Task {
    fn finish(&mut self, now: f64) {
        self.finished_at = Some(now);
        self.ran_s = self.since.map(|s| s.elapsed().as_secs_f64());
    }

    /// A runner takes over a running task. From here on the computer's clock can be set without
    /// ending (or never ending) it.
    fn take_over(&mut self, now: &Reading) {
        self.since = self.started_at.map(|s| {
            let ran = passed(self.start.as_ref(), s, now).max(0.0);
            let ran = Duration::try_from_secs_f64(ran).unwrap_or_default();
            let at = Instant::now();
            at.checked_sub(ran).unwrap_or(at)
        });
    }
}

impl PlanState {
    fn finish(&mut self) {
        let now = lb_common::clock::now();
        self.finished_at = Some(now.wall_ms as f64 / 1000.0);
        self.took_s = Some(passed(self.start.as_ref(), self.created_at, &now).max(0.0));
    }
    fn count(&self, s: TaskState) -> usize {
        self.tasks.iter().filter(|t| t.state == s).count()
    }
    fn exit_code(&self) -> i32 {
        match self.state {
            PlanStateKind::Succeeded => 0,
            PlanStateKind::Cancelled => 130,
            PlanStateKind::Running => 75,
            PlanStateKind::Failed => 1,
        }
    }
    fn get(&self, id: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.spec.id == id)
    }
}

// ------------------------------------------------------------------ storage

fn plans_dir(ctx: &Ctx) -> Result<PathBuf> {
    Ok(ctx.home()?.join("plans"))
}

fn state_path(ctx: &Ctx, id: &str) -> Result<PathBuf> {
    if !valid_id(id) {
        bail!("bad plan id {id:?}");
    }
    Ok(plans_dir(ctx)?.join(format!("{id}.json")))
}

fn cancel_path(ctx: &Ctx, id: &str) -> Result<PathBuf> {
    Ok(state_path(ctx, id)?.with_extension("cancel"))
}

pub fn load(ctx: &Ctx, id: &str) -> Result<PlanState> {
    let p = state_path(ctx, id)?;
    let b = std::fs::read(&p).with_context(|| format!("no plan {id} ({})", p.display()))?;
    serde_json::from_slice(&b).with_context(|| format!("reading {}", p.display()))
}

fn save(ctx: &Ctx, st: &PlanState) -> Result<()> {
    let p = state_path(ctx, &st.id)?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(st)?)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}

fn list_ids(ctx: &Ctx) -> Result<Vec<String>> {
    let Ok(rd) = std::fs::read_dir(plans_dir(ctx)?) else {
        return Ok(Vec::new());
    };
    Ok(rd
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".json").map(String::from)
        })
        .filter(|n| valid_id(n))
        .collect())
}

fn newest(ctx: &Ctx) -> Result<Option<String>> {
    let mut best: Option<(f64, String)> = None;
    for id in list_ids(ctx)? {
        if let Ok(st) = load(ctx, &id)
            && best.as_ref().is_none_or(|(t, _)| st.created_at >= *t)
        {
            best = Some((st.created_at, id));
        }
    }
    Ok(best.map(|(_, id)| id))
}

fn create_state(ctx: &Ctx, plan: Plan, hooks: Hooks, file: Option<String>) -> Result<PlanState> {
    // An agent that nobody knows would only fail once its turn comes.
    for t in &plan.tasks {
        if let Some(a) = &t.agent {
            let kind = agent::find_kind(ctx, a).with_context(|| format!("task {}", t.id))?;
            agent::build_spawn_cmd(&kind, t.bin.as_deref(), &t.args, t.prompt.as_deref())
                .with_context(|| format!("task {}", t.id))?;
        }
    }
    let dir = plans_dir(ctx)?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    // A fresh id: the name, else name-2, name-3...
    let mut id = None;
    for i in 1..10_000 {
        let cand = if i == 1 {
            plan.name.clone()
        } else {
            format!("{}-{i}", plan.name)
        };
        let p = dir.join(format!("{cand}.json"));
        if std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&p)
            .is_ok()
        {
            id = Some(cand);
            break;
        }
    }
    let id = id.ok_or_else(|| anyhow!("no free plan id for {}", plan.name))?;
    let _ = std::fs::remove_file(dir.join(format!("{id}.cancel")));
    let tasks = plan
        .tasks
        .into_iter()
        .map(|mut spec| {
            if spec.label.is_empty() {
                spec.label = format!("{id}.{}", spec.id);
            }
            Task {
                spec,
                state: TaskState::Pending,
                attempt: 0,
                pane: None,
                started_at: None,
                start: None,
                since: None,
                ran_s: None,
                finished_at: None,
                exit_code: None,
                reason: None,
                worktree: None,
                starting: false,
                history: Vec::new(),
            }
        })
        .collect();
    let parent_pane = if ctx.remote().is_none() {
        std::env::var("LADYBIRD_PANE")
            .ok()
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let st = PlanState {
        version: 1,
        id,
        name: plan.name,
        file,
        state: PlanStateKind::Running,
        created_at: now_f(),
        start: Some(lb_common::clock::now().into()),
        took_s: None,
        finished_at: None,
        runner_pid: None,
        server: None,
        max_parallel: plan.max_parallel,
        session: plan.session,
        split: plan.split,
        close_on_success: plan.close_on_success,
        hooks,
        parent_pane,
        tasks,
    };
    save(ctx, &st)?;
    Ok(st)
}

fn detach(ctx: &Ctx, id: &str) -> Result<()> {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(plans_dir(ctx)?.join(format!("{id}.log")))
        .context("opening the plan log")?;
    let log2 = log.try_clone()?;
    let exe = std::env::current_exe().context("finding lb")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--home").arg(ctx.home()?);
    if let Some(s) = ctx.remote() {
        cmd.arg("--server").arg(s);
    }
    if let Some(t) = ctx.token() {
        cmd.env("LADYBIRD_TOKEN", t);
    }
    if let Some(fp) = ctx.fingerprint() {
        cmd.env("LADYBIRD_FINGERPRINT", fp);
    }
    cmd.args(["plan", "resume", id])
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(log2);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    lb_common::child::only_stdio(&mut cmd);
    // The runner records its own pid (writing it here could overwrite its first progress).
    let mut child = cmd.spawn().context("starting the plan runner")?;
    // In a process that goes on (`lb mcp`) a finished runner would stay as a zombie.
    std::thread::Builder::new()
        .name("plan-runner".into())
        .spawn(move || child.wait())
        .context("watching the plan runner")?;
    Ok(())
}

/// The lock a plan's runner holds while it lives. Unlike its pid it cannot belong to another
/// process later. `None`: a runner is there.
fn lock_runner(ctx: &Ctx, st: &PlanState, look: bool) -> Result<Option<std::fs::File>> {
    let p = state_path(ctx, &st.id)?.with_extension("lock");
    // Before 0.7 there was only the pid.
    if !p.exists()
        && st
            .runner_pid
            .is_some_and(|pid| pid != std::process::id() && pid_alive(pid))
    {
        return Ok(None);
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&p)
        .with_context(|| format!("opening {}", p.display()))?;
    // Those who only look do not get in each other's way.
    match if look {
        f.try_lock_shared()
    } else {
        f.try_lock()
    } {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("locking {}", p.display()))
        }
    }
}

/// The plan, if no runner has it. A program that a killed runner was just starting has a copy of
/// the runner's lock for a moment, so with a runner that is gone one look is not an answer.
fn resumable(ctx: &Ctx, id: &str) -> Result<PlanState> {
    let t = Instant::now();
    loop {
        let st = load(ctx, id)?;
        if !runner_alive(ctx, &st) {
            return Ok(st);
        }
        if st.runner_pid.is_some_and(pid_alive) || t.elapsed() > Duration::from_secs(2) {
            bail!(
                "plan {id} is still running (runner pid {}); lb plan status {id} --watch follows it",
                st.runner_pid.unwrap_or(0)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn runner_alive(ctx: &Ctx, st: &PlanState) -> bool {
    !st.state.is_terminal() && lock_runner(ctx, st, true).is_ok_and(|l| l.is_none())
}

#[cfg(unix)]
pub(crate) fn pid_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let Some(p) = rustix::process::Pid::from_raw(raw) else {
        return false;
    };
    match rustix::process::test_kill_process(p) {
        Ok(()) => true,
        Err(e) => e == rustix::io::Errno::PERM,
    }
}

#[cfg(not(unix))]
pub(crate) fn pid_alive(_pid: u32) -> bool {
    false
}

fn now_f() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

// ------------------------------------------------------------------ cancel

fn cancel(ctx: &Ctx, id: &str) -> Result<PlanState> {
    let st = load(ctx, id)?;
    if st.state.is_terminal() {
        return Ok(st);
    }
    std::fs::write(cancel_path(ctx, id)?, b"cancel\n")?;
    // A runner closes the panes and writes the final state.
    let t = Instant::now();
    let _lock = loop {
        if let Some(lock) = lock_runner(ctx, &st, false)? {
            break lock;
        }
        let cur = load(ctx, id)?;
        if cur.state.is_terminal() {
            return Ok(cur);
        }
        if t.elapsed() > Duration::from_secs(15) {
            bail!(
                "runner pid {} did not stop the plan within 15 s",
                cur.runner_pid.unwrap_or(0)
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // No runner: clean up here. It may have ended the plan just now.
    let mut st = load(ctx, id)?;
    if st.state.is_terminal() {
        let _ = std::fs::remove_file(cancel_path(ctx, id)?);
        return Ok(st);
    }
    let mut conn = ctx.connect_existing().ok().flatten();
    apply_cancel(&mut st, conn.as_mut());
    save(ctx, &st)?;
    let _ = std::fs::remove_file(cancel_path(ctx, id)?);
    Ok(st)
}

fn apply_cancel(st: &mut PlanState, mut conn: Option<&mut crate::conn::Conn>) {
    let now = now_f();
    for t in &mut st.tasks {
        match t.state {
            TaskState::Running => {
                if let (Some(c), Some(p)) = (conn.as_deref_mut(), &t.pane) {
                    let _ = c.call("pane.close", json!({ "target": p }));
                }
                t.state = TaskState::Cancelled;
                t.reason = Some("cancelled".into());
                t.finish(now);
            }
            TaskState::Pending => {
                t.state = TaskState::Cancelled;
                t.reason = Some("cancelled".into());
            }
            _ => {}
        }
    }
    st.state = PlanStateKind::Cancelled;
    st.finish();
    st.runner_pid = None;
}

// ------------------------------------------------------------------ runner

struct Runner<'a> {
    ctx: &'a Ctx,
    conn: Option<crate::conn::Conn>,
    lost_since: Option<Instant>,
    hooks: Vec<Child>,
    verbose: bool,
}

impl Runner<'_> {
    fn conn(&mut self) -> Option<&mut crate::conn::Conn> {
        if self.conn.is_none() {
            match self.ctx.connect_existing() {
                Ok(Some(c)) => {
                    self.conn = Some(c);
                    self.lost_since = None;
                }
                _ => {
                    self.lost_since.get_or_insert_with(Instant::now);
                }
            }
        }
        self.conn.as_mut()
    }

    fn call(&mut self, method: &str, p: Value) -> Result<Value> {
        let Some(c) = self.conn() else {
            bail!("server not reachable");
        };
        match c.call(method, p) {
            Ok(v) => Ok(v),
            Err(e) => {
                // A server error is an answer; anything else means the connection broke.
                if e.downcast_ref::<crate::conn::ServerError>().is_none() {
                    self.conn = None;
                    self.lost_since.get_or_insert_with(Instant::now);
                }
                Err(e)
            }
        }
    }

    fn log(&self, st: &PlanState, msg: &str) {
        if self.verbose {
            let t = crate::clock::hms(now_f() as u64);
            lb_common::errln!("{t} {} {msg}", st.id);
        }
    }

    fn hook(&mut self, cmd: &Option<String>, env: &[(&str, String)]) {
        let Some(cmd) = cmd.as_deref().filter(|c| !c.trim().is_empty()) else {
            return;
        };
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(cmd).stdin(Stdio::null());
        for (k, v) in env {
            c.env(k, v);
        }
        match c.spawn() {
            Ok(child) => self.hooks.push(child),
            Err(e) => eprintln!("lb: hook: {e}"),
        }
        self.hooks
            .retain_mut(|h| !matches!(h.try_wait(), Ok(Some(_))));
    }

    fn drain_hooks(&mut self) {
        let t = Instant::now();
        while !self.hooks.is_empty() && t.elapsed() < Duration::from_secs(10) {
            self.hooks
                .retain_mut(|h| !matches!(h.try_wait(), Ok(Some(_))));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn instance_key(info: &Value) -> String {
    format!(
        "{}:{}",
        info.get("pid").and_then(Value::as_u64).unwrap_or(0),
        info.get("started_at").and_then(Value::as_u64).unwrap_or(0)
    )
}

fn task_env(st: &PlanState, t: &Task) -> Vec<(&'static str, String)> {
    vec![
        ("LB_PLAN", st.id.clone()),
        ("LB_TASK", t.spec.id.clone()),
        ("LB_STATE", t.state.as_str().into()),
        ("LB_PANE", t.pane.clone().unwrap_or_default()),
        ("LB_LABEL", t.spec.label.clone()),
        (
            "LB_EXIT",
            t.exit_code.map(|c| c.to_string()).unwrap_or_default(),
        ),
        ("LB_REASON", t.reason.clone().unwrap_or_default()),
        ("LB_ATTEMPT", t.attempt.to_string()),
    ]
}

/// Say once that a resumed agent needs a word from the user, and take it back when it goes on.
/// Returns whether the state changed.
fn tell_cut_off(r: &mut Runner, st: &mut PlanState, i: usize, snap: &Value) -> bool {
    let t = &st.tasks[i];
    let Some(pane) = t.pane.clone() else {
        return false;
    };
    let cut = pane_by_id(snap, &pane).is_some_and(cut_off);
    let told = t.reason.as_deref().is_some_and(|s| s.starts_with(CUT_OFF));
    if cut == told {
        return false;
    }
    st.tasks[i].reason = cut.then(|| format!("{CUT_OFF}: tell it to go on in {pane}"));
    if cut {
        let title = format!("Plan {} waits for you", st.id);
        let body = format!("{} was {CUT_OFF}: tell it to go on", st.tasks[i].spec.id);
        let _ = r.call(
            "notify",
            json!({ "title": title, "body": body, "target": pane }),
        );
        r.log(st, &body);
    }
    true
}

/// Reason of a running task whose agent was working when the server stopped.
const CUT_OFF: &str = "interrupted by a server restart";

/// The outcome of a finished attempt.
struct Outcome {
    ok: bool,
    exit_code: Option<i32>,
    reason: String,
}

fn run_loop(ctx: &Ctx, id: &str, verbose: bool) -> Result<i32> {
    // Two runners would start everything twice. `lb plan status` looks at the lock for a moment
    // too, so one refusal is not an answer.
    let t = Instant::now();
    let _lock = loop {
        if let Some(l) = lock_runner(ctx, &load(ctx, id)?, false)? {
            break l;
        }
        if t.elapsed() > Duration::from_secs(1) {
            bail!("plan {id} has a runner already");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut st = load(ctx, id)?;
    if st.state.is_terminal() {
        return Ok(st.exit_code());
    }
    st.runner_pid = Some(std::process::id());
    save(ctx, &st)?;
    let mut r = Runner {
        ctx,
        conn: None,
        lost_since: None,
        hooks: Vec::new(),
        verbose,
    };
    if r.conn.is_none() {
        // First contact may start a local server, like any other lb command.
        r.conn = Some(ctx.connect()?);
    }
    r.log(&st, "running");
    let code = loop {
        let mut dirty = false;
        if cancel_path(ctx, id)?.exists() {
            let conn = r.conn();
            apply_cancel(&mut st, conn);
            let _ = std::fs::remove_file(cancel_path(ctx, id)?);
            save(ctx, &st)?;
            r.log(&st, "cancelled");
            let on_done = st.hooks.on_done.clone();
            r.hook(
                &on_done,
                &[("LB_PLAN", st.id.clone()), ("LB_STATE", "cancelled".into())],
            );
            break 130;
        }

        // Server identity: a new instance means it restarted under us.
        let info = r.call("server.info", json!({})).ok();
        let Some(info) = info else {
            if r.lost_since.is_some_and(|t| t.elapsed() > RECONNECT_FOR) {
                st.runner_pid = None;
                save(ctx, &st)?;
                eprintln!(
                    "lb: server unreachable for {} s; continue with: lb plan resume {}",
                    RECONNECT_FOR.as_secs(),
                    st.id
                );
                break 75;
            }
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        let key = instance_key(&info);
        if st.server.as_deref() != Some(key.as_str()) {
            if st.server.is_some() {
                after_restart(&mut r, &mut st);
            }
            st.server = Some(key);
            dirty = true;
        }

        let snap = match r.call("state.get", json!({})) {
            Ok(s) => s,
            Err(_) => {
                std::thread::sleep(TICK);
                continue;
            }
        };

        // Running tasks: finished, timed out or gone?
        for i in 0..st.tasks.len() {
            if st.tasks[i].state != TaskState::Running {
                continue;
            }
            if st.tasks[i].since.is_none() {
                st.tasks[i].take_over(&lb_common::clock::now());
            }
            let Some(out) = check(&mut r, &st.tasks[i], &snap) else {
                dirty |= tell_cut_off(&mut r, &mut st, i, &snap);
                continue;
            };
            dirty = true;
            finish_attempt(&mut r, &mut st, i, out);
        }

        // Tasks whose dependencies can no longer succeed.
        loop {
            let mut changed = false;
            for i in 0..st.tasks.len() {
                if st.tasks[i].state != TaskState::Pending {
                    continue;
                }
                let bad = st.tasks[i].spec.depends_on.iter().find(|d| {
                    st.get(d).is_some_and(|t| {
                        matches!(
                            t.state,
                            TaskState::Failed | TaskState::Skipped | TaskState::Cancelled
                        )
                    })
                });
                if let Some(d) = bad.cloned() {
                    let t = &mut st.tasks[i];
                    t.state = TaskState::Skipped;
                    t.reason = Some(format!("dependency {d} did not succeed"));
                    changed = true;
                    let env = task_env(&st, &st.tasks[i]);
                    let hook = st.hooks.on_task.clone();
                    r.hook(&hook, &env);
                    r.log(&st, &format!("{} skipped", st.tasks[i].spec.id));
                }
            }
            if !changed {
                break;
            }
            dirty = true;
        }

        // Start what is ready.
        let mut running = st.count(TaskState::Running);
        for i in 0..st.tasks.len() {
            if running >= st.max_parallel {
                break;
            }
            let t = &st.tasks[i];
            if t.state != TaskState::Pending {
                continue;
            }
            let ready = t
                .spec
                .depends_on
                .iter()
                .all(|d| st.get(d).is_some_and(|x| x.state == TaskState::Succeeded));
            if !ready {
                continue;
            }
            start(&mut r, &mut st, i);
            dirty = true;
            if st.tasks[i].state == TaskState::Running {
                running += 1;
            }
        }

        if st.tasks.iter().all(|t| t.state.is_terminal()) {
            st.state = if st.tasks.iter().all(|t| t.state == TaskState::Succeeded) {
                PlanStateKind::Succeeded
            } else {
                PlanStateKind::Failed
            };
            st.finish();
            st.runner_pid = None;
            save(ctx, &st)?;
            r.log(&st, st.state.as_str());
            let on_done = st.hooks.on_done.clone();
            r.hook(
                &on_done,
                &[
                    ("LB_PLAN", st.id.clone()),
                    ("LB_STATE", st.state.as_str().into()),
                ],
            );
            break st.exit_code();
        }
        if dirty {
            save(ctx, &st)?;
        }
        std::thread::sleep(TICK);
    };
    r.drain_hooks();
    if r.verbose && !ctx.json_mode() {
        let st = load(ctx, id)?;
        print!("{}", render(&st, &lb_common::clock::now()));
    } else if ctx.json_mode() {
        let st = load(ctx, id)?;
        ctx.out(&json!(st), String::new)?;
    }
    Ok(code)
}

/// After a server restart: agent panes resume themselves and stay watched; command panes came
/// back as shells, so those tasks run again (a rerun, not a retry).
fn after_restart(r: &mut Runner, st: &mut PlanState) {
    let mut changed = false;
    let snap = r.call("state.get", json!({})).unwrap_or(Value::Null);
    for t in &mut st.tasks {
        // The pane of a command that was just being started is a shell now, too.
        if t.starting && t.spec.agent.is_none() {
            t.starting = false;
            let pane = pane_by_label(&snap, &t.spec.label).and_then(|p| p["id"].as_str());
            t.history
                .extend(pane.map(|p| restarted(t.attempt, Some(p.into()))));
            t.attempt = t.attempt.saturating_sub(1);
        }
    }
    for i in 0..st.tasks.len() {
        let t = &st.tasks[i];
        if t.state != TaskState::Running || t.spec.agent.is_some() {
            continue;
        }
        if let Some(p) = t.pane.clone() {
            let _ = r.call("pane.close", json!({ "target": p }));
        }
        let t = &mut st.tasks[i];
        let pane = t.pane.take();
        t.history.push(restarted(t.attempt, pane));
        t.attempt = t.attempt.saturating_sub(1);
        t.state = TaskState::Pending;
        t.started_at = None;
        t.start = None;
        changed = true;
    }
    if changed {
        r.log(st, "server restarted: rerunning interrupted command tasks");
    }
}

fn restarted(attempt: u32, pane: Option<String>) -> Attempt {
    Attempt {
        attempt,
        pane,
        exit_code: None,
        reason: "server restarted; running again".into(),
        tail: String::new(),
    }
}

fn pane_by_id<'v>(snap: &'v Value, id: &str) -> Option<&'v Value> {
    snap.get("panes")?.get(id)
}

fn pane_by_label<'v>(snap: &'v Value, label: &str) -> Option<&'v Value> {
    snap.get("panes")?
        .as_object()?
        .values()
        .find(|p| p.get("label").and_then(Value::as_str) == Some(label))
}

fn check(r: &mut Runner, t: &Task, snap: &Value) -> Option<Outcome> {
    let pane_id = t.pane.as_deref()?;
    let Some(p) = pane_by_id(snap, pane_id) else {
        return Some(Outcome {
            ok: false,
            exit_code: None,
            reason: "pane closed".into(),
        });
    };
    let exit = p.get("exit_code").and_then(Value::as_i64).map(|c| c as i32);
    let state = p
        .pointer("/status/state")
        .and_then(Value::as_str)
        .unwrap_or("idle");
    let s = &t.spec.success;
    // Commands end when they exit (status heuristics only guess); agents also end on a
    // done/failed status, since a finished agent TUI keeps running.
    let is_agent = t.spec.agent.is_some();
    // An agent that was cut off by a restart shows its conversation and looks finished.
    if cut_off(p) && exit.is_none() {
        return None;
    }
    let finished = exit.is_some()
        || (is_agent && s.exit_code.is_none() && matches!(state, "done" | "failed"))
        || (s.status.as_deref().is_some_and(|w| w == state) && state != "idle");
    if !finished {
        if let (Some(to), Some(since)) = (t.spec.timeout, t.since)
            && since.elapsed().as_secs_f64() > to
        {
            let _ = r.call("pane.close", json!({ "target": pane_id }));
            return Some(Outcome {
                ok: false,
                exit_code: None,
                reason: format!("timed out after {to} s"),
            });
        }
        return None;
    }
    let mut ok = true;
    let mut why = Vec::new();
    if let Some(codes) = &s.exit_code {
        match exit {
            Some(c) if codes.contains(&c) => why.push(format!("exit {c}")),
            Some(c) => {
                ok = false;
                why.push(format!("exit {c}"));
            }
            None => {
                ok = false;
                why.push(format!("no exit code (status {state})"));
            }
        }
    }
    if let Some(w) = &s.status {
        if state == w {
            why.push(format!("status {state}"));
        } else {
            ok = false;
            why.push(format!("status {state}, wanted {w}"));
        }
    }
    if let Some(re) = &s.regex {
        let text = output(r, pane_id, s.lines.unwrap_or(DEFAULT_REGEX_LINES));
        let hit = regex::Regex::new(re).is_ok_and(|rx| rx.is_match(&text));
        if hit {
            why.push(format!("matched /{re}/"));
        } else {
            ok = false;
            why.push(format!("no match for /{re}/"));
        }
    }
    Some(Outcome {
        ok,
        exit_code: exit,
        reason: why.join(", "),
    })
}

/// Whether a pane only looks done: its agent was resumed after a server restart and nobody told it
/// to go on.
fn cut_off(p: &Value) -> bool {
    p.pointer("/status/reason").and_then(Value::as_str) == Some(lb_proto::model::RESTORED)
}

/// The last command block (OSC 133) if the pane has one, else its last `lines` lines.
fn output(r: &mut Runner, pane: &str, lines: u64) -> String {
    if let Ok(v) = r.call("pane.capture", json!({ "target": pane, "block": "last" }))
        && let Some(t) = v.get("text").and_then(Value::as_str)
        && !t.trim().is_empty()
    {
        return t.to_string();
    }
    r.call(
        "pane.capture",
        json!({ "target": pane, "scrollback": true, "lines": lines.clamp(1, 100_000) }),
    )
    .ok()
    .and_then(|v| v.get("text").and_then(Value::as_str).map(String::from))
    .unwrap_or_default()
}

fn finish_attempt(r: &mut Runner, st: &mut PlanState, i: usize, out: Outcome) {
    let now = now_f();
    let pane = st.tasks[i].pane.clone();
    if out.ok {
        let t = &mut st.tasks[i];
        t.state = TaskState::Succeeded;
        t.exit_code = out.exit_code;
        t.reason = Some(out.reason);
        t.finish(now);
        if st.close_on_success
            && let Some(p) = &pane
        {
            let _ = r.call("pane.close", json!({ "target": p }));
        }
    } else {
        let tail = match &pane {
            Some(p) if out.reason != "pane closed" => {
                let s = output(r, p, TAIL_LINES);
                let lines: Vec<&str> = s.trim_end().lines().collect();
                lines[lines.len().saturating_sub(TAIL_LINES as usize)..].join("\n")
            }
            _ => String::new(),
        };
        let t = &mut st.tasks[i];
        let retries_used = t
            .history
            .iter()
            .filter(|a| !a.reason.starts_with("server restarted"))
            .count() as u32;
        if retries_used < t.spec.retries {
            t.history.push(Attempt {
                attempt: t.attempt,
                pane: pane.clone(),
                exit_code: out.exit_code,
                reason: out.reason.clone(),
                tail,
            });
            t.state = TaskState::Pending;
            t.pane = None;
            t.started_at = None;
            t.start = None;
            t.reason = Some(format!("retrying after: {}", out.reason));
            if let Some(p) = &pane {
                let _ = r.call("pane.close", json!({ "target": p }));
            }
            let msg = format!(
                "{} attempt {} failed ({}); retrying",
                t.spec.id, t.attempt, out.reason
            );
            r.log(st, &msg);
            return;
        }
        t.state = TaskState::Failed;
        t.exit_code = out.exit_code;
        t.reason = Some(if tail.is_empty() {
            out.reason
        } else {
            format!("{}\n{tail}", out.reason)
        });
        t.finish(now);
    }
    let t = &st.tasks[i];
    let first = t
        .reason
        .as_deref()
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("");
    r.log(st, &format!("{} {} ({first})", t.spec.id, t.state.as_str()));
    let env = task_env(st, t);
    let hook = st.hooks.on_task.clone();
    r.hook(&hook, &env);
}

fn start(r: &mut Runner, st: &mut PlanState, i: usize) {
    let res = start_inner(r, st, i);
    if res.is_err() && r.conn.is_none() {
        // The connection broke: the pane may be there or not. Looked at when the server is back.
        return;
    }
    let t = &mut st.tasks[i];
    t.starting = false;
    match res {
        Ok(pane) => {
            t.pane = Some(pane.clone());
            t.state = TaskState::Running;
            t.started_at = Some(now_f());
            t.start = Some(lb_common::clock::now().into());
            t.since = Some(Instant::now());
            t.reason = None;
            let msg = format!("{} started in {pane} (attempt {})", t.spec.id, t.attempt);
            r.log(st, &msg);
        }
        Err(e) => {
            let msg = format!("could not start: {e:#}");
            let t = &mut st.tasks[i];
            t.state = TaskState::Running; // judged below like any failed attempt
            t.pane = None;
            finish_attempt(
                r,
                st,
                i,
                Outcome {
                    ok: false,
                    exit_code: None,
                    reason: msg,
                },
            );
        }
    }
}

fn start_inner(r: &mut Runner, st: &mut PlanState, i: usize) -> Result<String> {
    let ctx = r.ctx;
    let again = std::mem::take(&mut st.tasks[i].starting);
    if !again {
        st.tasks[i].attempt += 1;
    }
    let spec = st.tasks[i].spec.clone();

    // A pane left by an earlier attempt (or a rerun after a restart) holds the label.
    let snap = match r.call("state.get", json!({})) {
        Ok(s) => s,
        Err(e) => {
            // Not started: the same attempt is tried again.
            st.tasks[i].starting = again;
            if !again {
                st.tasks[i].attempt -= 1;
            }
            return Err(e);
        }
    };
    if let Some(old) = pane_by_label(&snap, &spec.label)
        && let Some(oid) = old.get("id").and_then(Value::as_str)
    {
        if again {
            // It did start; only the answer or the last save was lost.
            return Ok(oid.to_string());
        }
        let mine = st.tasks[i]
            .history
            .iter()
            .any(|a| a.pane.as_deref() == Some(oid));
        if mine {
            let _ = r.call("pane.close", json!({ "target": oid }));
        } else {
            bail!("label {} is taken by pane {oid}", spec.label);
        }
    }

    // Saved with everything below, before it happens.
    st.tasks[i].starting = true;
    let mut cwd = spec.cwd.clone();
    if let Some(name) = &spec.worktree {
        if ctx.remote().is_some() {
            bail!("worktree tasks need a local server");
        }
        make_worktree(ctx, st, i, name)?;
        if let Some(w) = &st.tasks[i].worktree {
            cwd = w.path.clone();
        }
    }

    let mut env: serde_json::Map<String, Value> = spec
        .env
        .iter()
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    env.insert("LB_PLAN".into(), json!(st.id));
    env.insert("LB_TASK".into(), json!(spec.id));
    let mut p = json!({
        "label": spec.label,
        "cwd": cwd,
        "env": env,
        // A task that starts must not take the keyboard away from what the user types into.
        "focus": false,
    });
    if st.split != "tab" {
        p["split"] = json!(st.split);
    }
    if let Some(s) = &st.session {
        p["session"] = json!(s);
    }
    match (&spec.command, &spec.agent) {
        (Some(c), _) => p["command"] = c.clone(),
        (None, Some(a)) => {
            let kind = agent::find_kind(ctx, a)?;
            let (command, resume, agent_name) = agent::build_spawn_cmd(
                &kind,
                spec.bin.as_deref(),
                &spec.args,
                spec.prompt.as_deref(),
            )?;
            p["command"] = json!(command);
            p["resume"] = json!(resume);
            p["agent"] = json!(agent_name);
        }
        (None, None) => bail!("task has no command"),
    }
    let mut lin = json!({ "label": spec.id });
    if let Some(parent) = &st.parent_pane {
        lin["parent"] = json!(parent);
    }
    if let Some(w) = &st.tasks[i].worktree {
        lin["worktree"] = w.lineage_json();
    }
    if lin.get("parent").is_some() || lin.get("worktree").is_some() {
        p["lineage"] = lin;
    }
    save(ctx, st)?;
    let res = match r.call("run", p.clone()) {
        Err(e)
            if p.pointer("/lineage/parent").is_some()
                && e.downcast_ref::<crate::conn::ServerError>()
                    .is_some_and(|se| se.code == "not_found" && se.message.contains("pane")) =>
        {
            // The pane the plan was started from is gone.
            st.parent_pane = None;
            if let Some(l) = p.get_mut("lineage").and_then(Value::as_object_mut) {
                l.remove("parent");
                if !l.contains_key("worktree") {
                    p.as_object_mut().map(|o| o.remove("lineage"));
                }
            }
            r.call("run", p)?
        }
        x => x?,
    };
    let pane = res
        .pointer("/pane/id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("run returned no pane"))?
        .to_string();
    if let Some(w) = &mut st.tasks[i].worktree {
        w.pane = Some(pane.clone());
        let _ = worktree::save_record(ctx, w);
    }
    Ok(pane)
}

/// Give task `i` its worktree. It is saved before git makes it, so that a runner that is killed
/// here goes on with the same one instead of making a second.
fn make_worktree(ctx: &Ctx, st: &mut PlanState, i: usize, name: &str) -> Result<()> {
    if let Some(w) = &st.tasks[i].worktree {
        // It gets its label when it is complete.
        if w.label.is_some() {
            return Ok(());
        }
        if wt::resume_add(w)? {
            return made(ctx, st, i);
        }
        st.tasks[i].worktree = None;
    }
    let spec = st.tasks[i].spec.clone();
    let stem = wt::sanitize_name(&if name.is_empty() {
        format!("{}-{}", st.id, spec.id)
    } else {
        name.to_string()
    });
    let dir = Path::new(&spec.cwd);
    let repo = wt::Repo::of(dir)?;
    let root = repo.root(None)?;
    let base = repo.commit(dir, None)?;
    for n in 1..1000 {
        let w = wt::planned(&repo, &root, &wt::numbered(&stem, n), &base)?;
        st.tasks[i].worktree = Some(w.clone());
        save(ctx, st)?;
        match wt::add(&repo, &w) {
            Ok(()) => return made(ctx, st, i),
            Err(e) => {
                st.tasks[i].worktree = None;
                if let wt::AddError::Failed(e) = e {
                    return Err(e.into());
                }
            }
        }
    }
    bail!("no free worktree name for {stem:?}")
}

/// The worktree of task `i` is complete: record it, for `lb agent worktrees` too.
fn made(ctx: &Ctx, st: &mut PlanState, i: usize) -> Result<()> {
    let t = &mut st.tasks[i];
    if let Some(w) = &mut t.worktree {
        w.label = Some(t.spec.label.clone());
        let _ = worktree::save_record(ctx, w);
    }
    save(ctx, st)
}

// ------------------------------------------------------------------ status table

fn dur(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

pub fn render(st: &PlanState, now: &Reading) -> String {
    let total = st.tasks.len();
    let ok = st.count(TaskState::Succeeded);
    let took = match st.finished_at {
        Some(f) => st.took_s.unwrap_or(f - st.created_at),
        None => passed(st.start.as_ref(), st.created_at, now),
    };
    let mut out = format!(
        "plan {}  {}  {ok}/{total} succeeded  {}\n",
        st.id,
        st.state.as_str(),
        dur(took)
    );
    let w = st
        .tasks
        .iter()
        .map(|t| t.spec.id.chars().count())
        .max()
        .unwrap_or(4)
        .max(4);
    out.push_str(&format!(
        "{:<w$}  {:<9}  {:<5}  {:<5}  {:<7}  {:<16}  REASON\n",
        "TASK", "STATE", "TRY", "PANE", "TIME", "DEPENDS"
    ));
    for t in &st.tasks {
        let time = match (t.started_at, t.finished_at) {
            (Some(s), Some(f)) => dur(t.ran_s.unwrap_or(f - s)),
            (Some(s), None) => dur(passed(t.start.as_ref(), s, now)),
            _ => "-".into(),
        };
        let deps = if t.spec.depends_on.is_empty() {
            "-".to_string()
        } else {
            t.spec.depends_on.join(",")
        };
        let reason: String = t
            .reason
            .as_deref()
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect();
        out.push_str(&format!(
            "{:<w$}  {:<9}  {:<5}  {:<5}  {:<7}  {:<16}  {}\n",
            t.spec.id,
            t.state.as_str(),
            format!("{}/{}", t.attempt, t.spec.retries + 1),
            t.pane.as_deref().unwrap_or("-"),
            time,
            deps,
            reason
        ));
    }
    out
}

// ------------------------------------------------------------------ MCP helpers

/// Start a plan in the background from TOML text (MCP `plan_run`); returns its id.
pub fn start_detached(ctx: &Ctx, text: &str, base: &Path, stem: &str) -> Result<String> {
    check_plan_size(text)?;
    let mut plan = resolve(parse(text)?, base, stem)?;
    prepare_runbooks(ctx, &mut plan, false)?;
    let st = create_state(ctx, plan, Hooks::default(), None)?;
    detach(ctx, &st.id)?;
    Ok(st.id)
}

pub fn status_json(ctx: &Ctx, id: Option<&str>) -> Result<Value> {
    let id = match id {
        Some(i) => i.to_string(),
        None => newest(ctx)?.ok_or_else(|| anyhow!("no plans yet"))?,
    };
    let st = load(ctx, &id)?;
    let mut v = json!(st);
    v["runner_alive"] = json!(!st.state.is_terminal() && runner_alive(ctx, &st));
    Ok(v)
}

pub fn cancel_json(ctx: &Ctx, id: &str) -> Result<Value> {
    Ok(json!(cancel(ctx, id)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(text: &str) -> Result<Plan> {
        resolve(parse(text)?, Path::new("/base"), "p")
    }

    #[test]
    fn parses_and_defaults() {
        let p = plan(
            r#"
            name = "demo"
            [[task]]
            id = "a"
            command = "echo a"
            [[task]]
            id = "b"
            agent = "claude"
            prompt = "hi"
            depends_on = ["a"]
            worktree = true
            cwd = "sub"
            "#,
        )
        .unwrap();
        assert_eq!(p.name, "demo");
        assert_eq!(p.tasks[0].success.exit_code, Some(vec![0]));
        assert_eq!(p.tasks[1].success.status.as_deref(), Some("done"));
        assert_eq!(p.tasks[1].worktree.as_deref(), Some(""));
        assert_eq!(p.tasks[1].cwd, "/base/sub");
        assert_eq!(p.max_parallel, DEFAULT_PARALLEL);
    }

    #[test]
    fn rejects_bad_plans() {
        let cases = [
            ("", "no [[task]]"),
            ("[[task]]\nid='a'\n", "needs command or agent"),
            (
                "[[task]]\nid='a'\ncommand='x'\nagent='claude'\n",
                "not both",
            ),
            (
                "[[task]]\nid='a'\ncommand='x'\n[[task]]\nid='a'\ncommand='y'\n",
                "duplicate",
            ),
            (
                "[[task]]\nid='a'\ncommand='x'\ndepends_on=['z']\n",
                "unknown task",
            ),
            (
                "[[task]]\nid='a'\ncommand='x'\ndepends_on=['a']\n",
                "itself",
            ),
            (
                "[[task]]\nid='a'\ncommand='x'\ndepends_on=['b']\n[[task]]\nid='b'\ncommand='y'\ndepends_on=['a']\n",
                "cycle among: a, b",
            ),
            ("[[task]]\nid='a'\nagent='Vim'\n", "agent must be"),
            ("[[task]]\nid='a b'\ncommand='x'\n", "task id"),
            (
                "[[task]]\nid='a'\ncommand='x'\nsuccess={regex='('}\n",
                "bad regex",
            ),
            ("[[task]]\nid='a'\ncommand='x'\ntimeout=0\n", "timeout"),
            ("[[task]]\nid='a'\ncommand='x'\nbogus=1\n", "unknown field"),
            ("[[task]]\nid='a'\ncommand='x'\nprompt='y'\n", "agent tasks"),
            ("[[task]]\nid='a'\ncommand='x'\nlabel='p3'\n", "pane id"),
        ];
        for (text, want) in cases {
            let e = plan(text)
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_default();
            assert!(e.contains(want), "{text:?}: got {e:?}, want {want:?}");
        }
    }

    #[test]
    fn levels_follow_dependencies() {
        let p = plan(
            r#"
            [[task]]
            id = "d"
            command = "x"
            depends_on = ["b", "c"]
            [[task]]
            id = "b"
            command = "x"
            depends_on = ["a"]
            [[task]]
            id = "c"
            command = "x"
            depends_on = ["a"]
            [[task]]
            id = "a"
            command = "x"
            "#,
        )
        .unwrap();
        let l = levels(&p.tasks).unwrap();
        assert_eq!(l, vec![vec!["a"], vec!["b", "c"], vec!["d"]]);
    }

    #[test]
    fn exit_codes_accept_int_or_list() {
        let p = plan("[[task]]\nid='a'\ncommand='x'\nsuccess={exit_code=[0,3]}\n").unwrap();
        assert_eq!(p.tasks[0].success.exit_code, Some(vec![0, 3]));
        let p = plan("[[task]]\nid='a'\ncommand='x'\nsuccess={exit_code=2}\n").unwrap();
        assert_eq!(p.tasks[0].success.exit_code, Some(vec![2]));
    }

    fn at(wall_s: f64) -> Reading {
        Reading {
            wall_ms: (wall_s * 1000.0) as u64,
            up_ms: 5_000_000,
            boot: "a".into(),
        }
    }

    /// A runner that takes over trusts the clock once; setting it later neither ends a task early
    /// nor lets it run forever.
    #[test]
    fn a_time_limit_counts_from_the_start_whatever_the_clock_says() {
        let task = |started: Option<f64>| -> Task {
            let mut p = plan("[[task]]\nid='a'\ncommand='x'\n").unwrap();
            let mut spec = serde_json::to_value(p.tasks.remove(0)).unwrap();
            spec["state"] = json!("running");
            let mut t: Task = serde_json::from_value(spec).unwrap();
            t.started_at = started;
            t.take_over(&at(1000.0));
            t
        };
        let ran = |t: &Task| t.since.unwrap().elapsed().as_secs_f64();
        assert!((40.0..45.0).contains(&ran(&task(Some(960.0)))));
        // The clock was set back since the start, or is absurd: the limit starts again.
        for odd in [5000.0, -1e300, f64::NAN] {
            assert!(ran(&task(Some(odd))) < 5.0, "{odd}");
        }
        assert!(task(None).since.is_none());
        // A start saved with the other clock does not need it at all.
        let mut t = task(Some(5000.0));
        let mut then = at(0.0);
        then.up_ms -= 40_000;
        t.start = Some(then.into());
        t.take_over(&at(1000.0));
        assert!((40.0..45.0).contains(&ran(&t)));
    }

    #[test]
    fn render_has_every_task() {
        let p = plan("[[task]]\nid='alpha'\ncommand='x'\n[[task]]\nid='b'\ncommand='y'\ndepends_on=['alpha']\n").unwrap();
        let st = PlanState {
            version: 1,
            id: "p".into(),
            name: "p".into(),
            file: None,
            state: PlanStateKind::Running,
            created_at: 100.0,
            start: None,
            took_s: None,
            finished_at: None,
            runner_pid: None,
            server: None,
            max_parallel: 2,
            session: None,
            split: "tab".into(),
            close_on_success: false,
            hooks: Hooks::default(),
            parent_pane: None,
            tasks: p
                .tasks
                .into_iter()
                .map(|spec| Task {
                    spec,
                    state: TaskState::Pending,
                    attempt: 0,
                    pane: None,
                    started_at: None,
                    start: None,
                    since: None,
                    ran_s: None,
                    finished_at: None,
                    exit_code: None,
                    reason: Some("x\u{1b}[2Jy\nsecond".into()),
                    worktree: None,
                    starting: false,
                    history: Vec::new(),
                })
                .collect(),
        };
        let s = render(&st, &at(165.0));
        assert!(s.contains("plan p  running  0/2 succeeded  1m05s"), "{s}");
        assert!(s.contains("alpha"));
        assert!(s.contains("b      pending"), "{s}");
        assert!(!s.contains('\u{1b}'));
        assert!(!s.contains("second"));
        // The clock is set while it runs, and later once more.
        let mut st = st;
        st.start = Some(at(165.0).into());
        st.tasks[0].started_at = Some(150.0);
        st.tasks[0].start = st.start.clone();
        for wall in [-9e4, 0.0, 9e9] {
            let mut now = at(wall);
            now.up_ms = at(165.0).up_ms + 65_000;
            let s = render(&st, &now);
            assert_eq!(s.matches("1m05s").count(), 2, "{wall}: {s}");
        }
        st.finished_at = Some(20.0);
        st.took_s = Some(65.0);
        assert!(render(&st, &at(9e9)).contains("succeeded  1m05s"));
        st.tasks[0].started_at = None;
        // The state file round-trips.
        let back: PlanState = serde_json::from_value(json!(st)).unwrap();
        assert_eq!(back.tasks.len(), 2);
    }

    // [redteam] hostile plan text (MCP plan_run, plan files from a cloned repo).
    #[test]
    fn hostile_plans_fail_cleanly() {
        // Deep nesting: an error, not a stack overflow.
        for open in ["[", "{a="] {
            let text = format!("x={}", open.repeat(100_000));
            assert!(parse(&text).is_err());
        }
        // A 256-task chain and a wide fan-in with duplicate deps validate quickly.
        let mut t = String::new();
        for i in 0..MAX_TASKS {
            t.push_str(&format!("[[task]]\nid='t{i}'\ncommand='x'\n"));
            if i > 0 {
                let deps = vec![format!("'t{}'", i - 1); 200].join(",");
                t.push_str(&format!("depends_on=[{deps}]\n"));
            }
        }
        let p = plan(&t).unwrap();
        assert_eq!(levels(&p.tasks).unwrap().len(), MAX_TASKS);
        t.push_str("[[task]]\nid='one-too-many'\ncommand='x'\n");
        assert!(plan(&t).is_err());
        // Values never become keys: a newline in a string stays data.
        let p = plan("[[task]]\nid='a'\ncommand=\"x\\n[[task]]\\nid='b'\"\n").unwrap();
        assert_eq!(p.tasks.len(), 1);
        // Worktree names and the plan name are sanitized.
        let p =
            plan("name='../../x'\n[[task]]\nid='a'\ncommand='x'\nworktree='../-c core.x=y/..'\n")
                .unwrap();
        assert_eq!(p.name, "x");
        let wt = p.tasks[0].worktree.as_deref().unwrap();
        assert!(
            !wt.contains('/') && !wt.starts_with('-') && !wt.contains(".."),
            "{wt}"
        );
    }

    #[test]
    fn long_plan_names_leave_room_for_a_suffix() {
        let p = plan(&format!(
            "name='{}'\n[[task]]\nid='a'\ncommand='x'\n",
            "n".repeat(200)
        ))
        .unwrap();
        assert!(valid_id(&format!("{}-9999", p.name)), "{}", p.name);
    }

    #[test]
    fn inline_plans_are_size_capped() {
        let big = format!(
            "[[task]]\nid='a'\ncommand='{}'\n",
            "x".repeat(MAX_PLAN_BYTES as usize)
        );
        let e = check_plan_size(&big).unwrap_err();
        assert!(format!("{e:#}").contains("1 MiB"), "{e:#}");
        assert!(check_plan_size("[[task]]\nid='a'\ncommand='x'\n").is_ok());
    }
}
