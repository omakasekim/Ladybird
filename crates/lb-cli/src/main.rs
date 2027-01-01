//! `lb`: the Ladybird command line. Talks to `ladybirdd` over its Unix socket (or `--server ws://...`).
//! Fully synchronous: one connect, one request, one response for most commands.

mod advice;
mod agent;
mod alerts;
mod ask;
mod attach;
mod attention;
mod clock;
mod completions;
mod config;
mod conn;
mod connect;
mod doctor;
mod fleet;
mod forward;
#[cfg(test)]
mod fuzz_targets;
mod herdr;
mod history;
mod home;
mod import;
mod init;
mod layout;
mod man;
mod mcp;
mod open;
mod overview;
mod plan;
mod record;
mod restart;
mod review;
mod runbook;
mod share;
mod ssh;
mod text;
mod theme;
mod tree;
#[cfg(windows)]
mod windows;
mod worktree;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use clap::{Args, CommandFactory, Parser, Subcommand};
use conn::{Conn, Incoming, ServerError};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

/// Raw bytes per `pane.input` request when sending large or binary data (keeps frames far below 16 MiB).
const SEND_CHUNK: usize = 4 * 1024 * 1024;

#[derive(Parser)]
#[command(
    name = "lb",
    version = lb_proto::VERSION,
    about = "Ladybird terminal multiplexer: control panes, agents and the server",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(flatten)]
    g: Global,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct Global {
    /// Print machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Remote server URL (ws://, wss://) or name from servers.json. Env: LADYBIRD_SERVER.
    #[arg(long, global = true, value_name = "URL|NAME")]
    server: Option<String>,
    /// Token for --server. Env: LADYBIRD_TOKEN.
    #[arg(long, global = true)]
    token: Option<String>,
    /// TLS certificate fingerprint for wss:// URLs (sha256:<64 hex>). Env: LADYBIRD_FINGERPRINT.
    #[arg(long, global = true, value_name = "FP")]
    fingerprint: Option<String>,
    /// Data directory (default $LADYBIRD_HOME or ~/.ladybird).
    #[arg(long, global = true, value_name = "DIR")]
    home: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SplitArg {
    Right,
    Left,
    Below,
    Above,
    Tab,
}

impl SplitArg {
    fn as_str(self) -> &'static str {
        match self {
            SplitArg::Right => "right",
            SplitArg::Left => "left",
            SplitArg::Below => "below",
            SplitArg::Above => "above",
            SplitArg::Tab => "tab",
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// List sessions, tabs and panes with their status.
    #[command(alias = "list")]
    Ls,
    /// Run a command in a new tab or split; prints the pane id.
    Run {
        /// Unique name for the new pane; any command accepts it as a target.
        #[arg(long, short)]
        label: Option<String>,
        /// Where: right, left, below, above (split the active pane) or tab.
        #[arg(long, short)]
        split: Option<SplitArg>,
        /// Working directory (default: the current directory, for local servers).
        #[arg(long)]
        cwd: Option<String>,
        /// Session id or name.
        #[arg(long)]
        session: Option<String>,
        /// Extra environment, KEY=VALUE (repeatable).
        #[arg(long, short, value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// Wait for it to finish and exit with its exit code.
        #[arg(long, short)]
        wait: bool,
        /// The command. One argument is run by the shell; several are exec'd directly.
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<String>,
    },
    /// Wait until a pane's process exits (or its status becomes done/failed). Exits with its code.
    ///
    /// --until exit: only the process exit; idle: not working any more; prompt: ready for input
    /// (a shell prompt, or an agent or command asking you). --fresh only counts a command that
    /// ends after the last `lb send` to that pane, or from now on.
    Wait {
        target: Option<String>,
        /// Pane id or label (same as TARGET; default $LADYBIRD_PANE).
        #[arg(long, conflicts_with = "target")]
        pane: Option<String>,
        /// What to wait for.
        #[arg(long, value_parser = ["done", "exit", "idle", "prompt"])]
        until: Option<String>,
        /// Ignore the current state: wait for the command just sent, or the next one, to end.
        #[arg(long)]
        fresh: bool,
        /// Give up after this many seconds (exit 124).
        #[arg(long, short)]
        timeout: Option<f64>,
    },
    /// Panes that need you: waiting for approval or input, stalled, bell, finished, unread (all
    /// agents at a glance: lb agent).
    Attention {
        #[command(subcommand)]
        cmd: Option<attention::AttnCmd>,
        /// Only agent panes.
        #[arg(long)]
        agents: bool,
        /// Every pane, not only the ones that need you.
        #[arg(long, short)]
        all: bool,
    },
    /// Print a pane's text: the screen, scrollback (-b), the last N lines (-n) or a command block.
    Capture {
        target: Option<String>,
        /// Include scrollback.
        #[arg(short = 'b', long)]
        scrollback: bool,
        /// Only the last N lines.
        #[arg(short = 'n', long)]
        lines: Option<u64>,
        /// Only the output of the last command (needs shell integration, OSC 133).
        #[arg(long, conflicts_with = "block")]
        last_block: bool,
        /// Only the output of this command block (see `lb blocks`).
        #[arg(long)]
        block: Option<u64>,
    },
    /// List a pane's command blocks (OSC 133 shell integration).
    Blocks {
        target: Option<String>,
        /// Only the last N blocks.
        #[arg(short = 'n', long)]
        last: Option<u64>,
    },
    /// Print the unified diff in a pane's last command output (for agent hand-off).
    Diff { target: Option<String> },
    /// Type text into a pane. Escapes like \n \r \t \e \x03 are interpreted unless --raw.
    Send {
        target: String,
        /// The text, or - to read stdin (sent as raw bytes).
        text: String,
        /// Send the text as is.
        #[arg(long)]
        raw: bool,
        /// Press enter afterwards.
        #[arg(long)]
        enter: bool,
    },
    /// Stream server events as JSON lines.
    Events {
        /// Only these kinds (repeatable), e.g. pane.status.
        #[arg(long, short)]
        kind: Vec<String>,
        /// Only events of this session.
        #[arg(long)]
        session: Option<String>,
    },
    /// Set a pane's status: `lb status [TARGET] working|waiting|done|failed|idle`.
    Status {
        /// [TARGET] STATE; TARGET defaults to $LADYBIRD_PANE.
        #[arg(num_args = 1..=2, required = true)]
        args: Vec<String>,
        /// Short explanation shown next to the status.
        #[arg(long, short)]
        reason: Option<String>,
    },
    /// Show a notification in the Ladybird window (activity list). A desktop notification only
    /// when the user opted in with `notifications = true`.
    Notify {
        title: String,
        #[arg(default_value = "")]
        body: String,
        /// Pane the notification is about (default $LADYBIRD_PANE).
        #[arg(long, short)]
        pane: Option<String>,
    },
    /// Open the GUI; with FILE[:LINE[:COL]] open that file in your editor (open_handler).
    Open {
        file: Option<String>,
        /// Print the browser URL (with token) instead of launching the GUI.
        #[arg(long)]
        browser: bool,
    },
    /// Run a Lua script in the server (same API as init.lua).
    Do { script: PathBuf },
    /// List API methods, or describe one.
    Api { method: Option<String> },
    /// Call any API method: `lb call pane.split '{"target":"p1","direction":"right"}'`.
    Call {
        method: String,
        #[arg(default_value = "{}")]
        params: String,
    },
    /// Manage the server process (default: status).
    Server {
        #[command(subcommand)]
        action: Option<ServerCmd>,
    },
    /// Stop the server (state is kept and restored on next start).
    KillServer {
        /// Stop even when the latest changes cannot be saved (full disk); they are lost.
        #[arg(long)]
        force: bool,
    },
    /// Check the install and $LADYBIRD_HOME (server, versions, permissions, TLS, shells, fonts,
    /// GPU, disk, locks, logs, crash reports). Headless; never starts the server.
    Doctor {
        /// Apply the safe fixes (permissions, stale runtime files, an oversized server.log).
        #[arg(long)]
        fix: bool,
        /// Skip the GPU and font probe (lb-probe).
        #[arg(long)]
        no_probe: bool,
    },
    /// First-run setup: shell completion in your rc file (shown first, asks), a starter
    /// init.lua, a theme, then `lb doctor`. Safe to run again.
    Init(init::InitArgs),
    /// Print a shell completion script (pane and session names complete live in zsh, bash, fish).
    /// zsh: `eval "$(lb completions zsh)"`; bash: `eval "$(lb completions bash)"`;
    /// fish: `lb completions fish | source`.
    Completions {
        #[arg(value_enum)]
        shell: completions::ShellArg,
    },
    /// List themes, or import one from iTerm2, Ghostty, kitty or Alacritty.
    Theme {
        #[command(subcommand)]
        cmd: theme::ThemeCmd,
    },
    /// Attach this terminal to a pane (ctrl+\ detaches).
    Attach {
        target: Option<String>,
        /// Pass pane output to this terminal unfiltered. By default clipboard writes, titles,
        /// notifications, file links and queries the terminal would answer are dropped.
        #[arg(long)]
        raw: bool,
    },
    /// Create a new session.
    New {
        name: Option<String>,
        /// Working directory (default: the current directory).
        #[arg(long)]
        cwd: Option<String>,
        /// Command for the first pane (default: your shell).
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Split a pane.
    Split {
        target: Option<String>,
        /// right, left, below or above.
        #[arg(long, short, default_value = "right")]
        direction: String,
        /// Unique name for the new pane; any command accepts it as a target.
        #[arg(long, short)]
        label: Option<String>,
        /// Working directory (default: the target pane's cwd).
        #[arg(long)]
        cwd: Option<String>,
        /// Command for the new pane (default: your shell).
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Open a new tab in a session (default: the first session).
    Tab {
        session: Option<String>,
        /// Tab title.
        #[arg(long, short)]
        title: Option<String>,
        /// Command for the first pane (default: your shell).
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Set (or with no name, clear) a pane's label.
    Label {
        target: String,
        label: Option<String>,
    },
    /// Close a pane.
    Close { target: Option<String> },
    /// Focus a pane.
    Focus { target: String },
    /// Toggle zoom on a pane.
    Zoom { target: Option<String> },
    /// Restart a pane's command in place.
    Restart { target: Option<String> },
    /// Fork a pane: a new split in the same folder, for an agent with a copy of its conversation.
    Fork {
        target: Option<String>,
        /// right, left, below or above.
        #[arg(long, short)]
        direction: Option<String>,
    },
    /// Rename a session (s1) or tab (t1).
    Rename { id: String, name: String },
    /// Kill a session and all its panes.
    KillSession { session: String },
    /// Upload a file to the server's uploads/ dir; prints the stored path.
    Upload { file: PathBuf },
    /// Re-read init.lua and settings.lua.
    Reload,
    /// Check, read and change settings (`check` works without a server).
    Config {
        #[command(subcommand)]
        cmd: config::ConfigCmd,
    },
    /// Print versions of lb and the server.
    Version,
    /// Serve the Model Context Protocol on stdin/stdout so coding agents can drive Ladybird.
    Mcp(mcp::McpArgs),
    /// Show the fork tree of each session (pane lineage).
    Tree(tree::TreeArgs),
    /// Fork a pane into a new branch of the session tree.
    Branch(tree::BranchArgs),
    /// Export or import a whole session (layout, commands, cwd, labels, scrollback) as one file.
    Session {
        #[command(subcommand)]
        cmd: tree::SessionCmd,
    },
    /// Bring the workspaces of another terminal multiplexer over as sessions (herdr).
    Import {
        #[command(subcommand)]
        cmd: import::ImportCmd,
    },
    /// Workspace layouts: list, show, save a session as one, load one as a session.
    Layout {
        #[command(subcommand)]
        cmd: layout::LayoutCmd,
    },
    /// What every agent does and waits for; spawn, watch and answer agents (claude, codex, gemini, agy).
    Agent {
        #[command(subcommand)]
        cmd: Option<agent::AgentCmd>,
    },
    /// Run a plan: a DAG of commands and agents in panes (run, status, cancel, resume, ls).
    Plan {
        #[command(subcommand)]
        cmd: plan::PlanCmd,
    },
    /// Give one task to several agents, each in its own worktree; compare the results, pick one.
    Fleet {
        #[command(subcommand)]
        cmd: fleet::FleetCmd,
    },
    /// Run a Markdown runbook's sh/bash/zsh/console blocks as a checklist (status, trust, ls).
    Runbook(runbook::RunbookArgs),
    /// Connect to a remote ladybirdd over SSH or ws:// / wss:// and save it in servers.json.
    Connect(connect::ConnectArgs),
    /// Open a pane on an SSH host in one step (native SSH; installs nothing unless asked).
    Ssh(ssh::SshArgs),
    /// Disconnect a remote server (SSH tears down the control master; --forget removes it).
    Disconnect {
        /// Server name from servers.json.
        name: String,
        /// Also remove the server from servers.json.
        #[arg(long)]
        forget: bool,
    },
    /// List registered remote servers from servers.json.
    Servers,
    /// Manage pinned TLS certificate fingerprints in known_servers.json.
    Known {
        #[command(subcommand)]
        cmd: Option<connect::KnownCmd>,
    },
    /// Forward a local TCP port to a loopback port on a local or remote server.
    Forward(forward::ForwardArgs),
    /// Share sessions or panes with scoped tokens (viewer or controller).
    Share {
        #[command(subcommand)]
        cmd: share::ShareCmd,
    },
    /// Devices that get an alert when a pane waits for an answer. None does until its owner turns them on
    /// in the page of that device (docs/web.md, "Alerts on the phone").
    Alerts {
        #[command(subcommand)]
        action: Option<alerts::AlertsCmd>,
    },
    /// Record a pane to an asciicast v2 file (asciinema-compatible).
    Record(record::RecordArgs),
    /// Replay an asciicast v2 file into a new pane (sanitized like session import).
    Replay(record::ReplayArgs),
    /// Command history from shell integration: search, filter, show, re-run (--rerun ID).
    History(history::HistoryArgs),
    /// Regex search over the live scrollback of every pane on every connected server.
    Search(history::SearchArgs),
    /// Ask a local model (ai.enabled, loopback only) about a command block; streams the answer.
    Ask(ask::AskArgs),
    /// Ask the local model why the last failed command failed (`lb ask --last-failed`).
    Explain(ask::ExplainArgs),
    /// Review an agent's worktree: list worktrees with stats, or show one's diff in a pager pane.
    Review(review::ReviewArgs),
    /// Completion candidates for the shell scripts (never starts a server, silent on errors).
    #[command(name = "__complete", hide = true)]
    Complete {
        #[arg(value_enum)]
        kind: completions::Kind,
        #[arg(long, value_enum, default_value = "bash")]
        shell: completions::ShellArg,
    },
    /// Write the man pages (lb, its subcommands, ladybirdd, ladybird) into DIR.
    #[command(name = "__man", hide = true)]
    Man { dir: PathBuf },
}

#[derive(Subcommand)]
enum ServerCmd {
    /// Start the server in the background (no-op when running).
    Start {
        /// Port for HTTP/WebSocket clients (default 7711, 0 = pick a free one).
        #[arg(long)]
        port: Option<u16>,
        /// Address to listen on, e.g. 0.0.0.0 for LAN/Tailscale (token always required; a
        /// non-loopback address turns on TLS with a self-signed, pinned certificate).
        #[arg(long)]
        listen: Option<String>,
        /// Serve TLS (wss://) even on loopback.
        #[arg(long)]
        tls: bool,
        /// Start with no sessions instead of restoring the saved ones.
        #[arg(long)]
        no_restore: bool,
    },
    /// Stop the server gracefully.
    Stop {
        /// Stop even when the latest changes cannot be saved (full disk); they are lost.
        #[arg(long)]
        force: bool,
    },
    /// Let the installed server take over from the running one, after an update or just so. What runs in the
    /// panes goes on running.
    Restart {
        /// The ladybirdd that takes over (default: the one that belongs to this lb; with --server, the file
        /// that the server there was started from).
        #[arg(long, value_name = "FILE")]
        program: Option<PathBuf>,
    },
    /// Show server info (exit 3 when not running).
    Status,
}

/// True when `e` comes from writing to a closed pipe (`lb ... | head`, `| grep -q`).
fn is_broken_pipe(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

fn main() {
    // A closed stdout is not an error: exit quietly with status 0 like other Rust CLIs
    // (ripgrep, fd). `print!` panics on EPIPE, so catch that path in the panic hook too.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");
        if msg.contains("Broken pipe") || msg.contains("os error 32") {
            std::process::exit(0);
        }
        default_hook(info);
    }));
    let cli = Cli::parse();
    let code = match real_main(cli) {
        Ok(code) => code,
        Err(e) if is_broken_pipe(&e) => 0,
        Err(e) => {
            let (text, step) = advice::explain(&e);
            // It may quote what another computer sent.
            eprintln!("lb: {}", text::clean(&text));
            if let Some(step) = step {
                eprintln!("    {step}");
            }
            match e.downcast_ref::<ServerError>() {
                Some(se) if se.code == "conflict" && se.message.contains("timeout") => 124,
                _ => 1,
            }
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

#[derive(Clone)]
pub(crate) struct Ctx {
    g: Global,
}

impl Ctx {
    pub(crate) fn remote(&self) -> Option<String> {
        self.g.server.clone().or_else(|| {
            std::env::var("LADYBIRD_SERVER")
                .ok()
                .filter(|s| !s.is_empty())
        })
    }

    pub(crate) fn token(&self) -> Option<String> {
        self.g.token.clone().or_else(|| {
            std::env::var("LADYBIRD_TOKEN")
                .ok()
                .filter(|s| !s.is_empty())
        })
    }

    pub(crate) fn fingerprint(&self) -> Option<String> {
        self.g.fingerprint.clone().or_else(|| {
            std::env::var("LADYBIRD_FINGERPRINT")
                .ok()
                .filter(|s| !s.is_empty())
        })
    }

    pub(crate) fn home(&self) -> Result<PathBuf> {
        home::home_dir(self.g.home.as_deref())
    }

    pub(crate) fn json_mode(&self) -> bool {
        self.g.json
    }

    pub(crate) fn home_flag(&self) -> Option<&std::path::Path> {
        self.g.home.as_deref()
    }

    /// Connect, starting a local server when needed.
    pub(crate) fn connect(&self) -> Result<Conn> {
        match self.remote() {
            Some(target) => connect::connect_remote(self, &target),
            None => home::connect_or_start(&self.home()?),
        }
    }

    /// Connect without starting anything.
    pub(crate) fn connect_existing(&self) -> Result<Option<Conn>> {
        match self.remote() {
            Some(target) => connect::connect_remote(self, &target).map(Some),
            None => Ok(home::try_connect_local(&self.home()?)),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.connect()?.call(method, params)
    }

    /// Print `v` as JSON with --json, else the human string.
    pub(crate) fn out(&self, v: &Value, human: impl FnOnce() -> String) -> Result<()> {
        let mut o = std::io::stdout().lock();
        if self.g.json {
            serde_json::to_writer(&mut o, v)?;
            o.write_all(b"\n")?;
        } else {
            let s = text::only_colours(&human());
            if !s.is_empty() {
                o.write_all(s.as_bytes())?;
                if !s.ends_with('\n') {
                    o.write_all(b"\n")?;
                }
            }
        }
        Ok(())
    }
}

/// Explicit target, else the pane this command runs in.
fn target_or_env(t: Option<String>) -> Result<String> {
    t.or_else(|| {
        std::env::var("LADYBIRD_PANE")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .ok_or_else(|| {
        anyhow!(
            "no target: pass a pane id or label, or run inside a Ladybird pane ($LADYBIRD_PANE)"
        )
    })
}

pub(crate) fn command_value(cmd: &[String]) -> Option<Value> {
    match cmd.len() {
        0 => None,
        1 => Some(Value::String(cmd[0].clone())),
        _ => Some(json!(cmd)),
    }
}

fn insert_opt(obj: &mut Value, key: &str, v: Option<Value>) {
    if let (Some(v), Some(map)) = (v, obj.as_object_mut()) {
        map.insert(key.to_string(), v);
    }
}

fn local_cwd(ctx: &Ctx, cwd: Option<String>) -> Option<String> {
    cwd.or_else(|| {
        if ctx.remote().is_some() {
            return None;
        }
        std::env::current_dir()
            .ok()
            .map(|d| d.to_string_lossy().into_owned())
    })
}

fn pane_line(res: &Value) -> String {
    let pane = res.get("pane").unwrap_or(res);
    let id = pane.get("id").and_then(Value::as_str).unwrap_or("?");
    match pane.get("label").and_then(Value::as_str) {
        Some(l) => format!("{id} {l}"),
        None => id.to_string(),
    }
}

fn wait_exit_code(res: &Value) -> i32 {
    if let Some(c) = res.get("exit_code").and_then(Value::as_i64) {
        return c as i32;
    }
    match res.pointer("/status/state").and_then(Value::as_str) {
        Some("failed") => 1,
        _ => 0,
    }
}

fn do_wait(ctx: &Ctx, target: &str, timeout: Option<f64>) -> Result<i32> {
    let mut p = json!({ "target": target });
    insert_opt(&mut p, "timeout_s", timeout.map(|t| json!(t)));
    let res = ctx.call("wait", p)?;
    let code = wait_exit_code(&res);
    ctx.out(&res, || {
        let state = res
            .pointer("/status/state")
            .and_then(Value::as_str)
            .unwrap_or("done");
        match res.get("exit_code").and_then(Value::as_i64) {
            Some(c) => format!("{state} (exit {c})"),
            None => state.to_string(),
        }
    })?;
    Ok(code)
}

pub(crate) fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn send_bytes(ctx: &Ctx, target: &str, bytes: Vec<u8>) -> Result<()> {
    let mut conn = ctx.connect()?;
    if bytes.len() <= SEND_CHUNK
        && let Ok(s) = std::str::from_utf8(&bytes)
    {
        conn.call("pane.input", json!({ "target": target, "data": s }))?;
        return Ok(());
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    for chunk in bytes.chunks(SEND_CHUNK) {
        conn.call(
            "pane.input",
            json!({ "target": target, "data_b64": b64.encode(chunk) }),
        )?;
    }
    Ok(())
}

fn real_main(cli: Cli) -> Result<i32> {
    let ctx = Ctx { g: cli.g };
    let ctx = &ctx;
    match cli.cmd {
        Cmd::Mcp(a) => mcp::run(ctx, a),
        Cmd::History(a) => history::history(ctx, a),
        Cmd::Search(a) => history::search(ctx, a),
        Cmd::Ask(a) => ask::ask(ctx, a),
        Cmd::Explain(a) => ask::explain(ctx, a),
        Cmd::Review(a) => review::run(ctx, a),
        Cmd::Config { cmd } => config::run(ctx, cmd),
        Cmd::Tree(a) => tree::tree(ctx, a),
        Cmd::Branch(a) => tree::branch(ctx, a),
        Cmd::Session { cmd } => tree::session(ctx, cmd),
        Cmd::Import { cmd } => import::run(ctx, &cmd),
        Cmd::Layout { cmd } => layout::run(ctx, cmd),
        Cmd::Agent { cmd } => agent::run(ctx, cmd),
        Cmd::Plan { cmd } => plan::run(ctx, cmd),
        Cmd::Fleet { cmd } => fleet::run(ctx, cmd),
        Cmd::Runbook(a) => runbook::run(ctx, a),
        Cmd::Connect(a) => connect::connect(ctx, a),
        Cmd::Ssh(a) => ssh::run(ctx, a),
        Cmd::Disconnect { name, forget } => connect::disconnect(ctx, &name, forget),
        Cmd::Servers => connect::servers(ctx),
        Cmd::Known { cmd } => connect::known(ctx, cmd),
        Cmd::Forward(a) => forward::run(ctx, a),
        Cmd::Share { cmd } => share::run(ctx, cmd),
        Cmd::Alerts { action } => alerts::run(ctx, action.unwrap_or(alerts::AlertsCmd::Ls)),
        Cmd::Record(a) => record::record(ctx, a),
        Cmd::Replay(a) => record::replay(ctx, a),
        Cmd::Init(a) => init::run(ctx, a),
        Cmd::Theme { cmd } => theme::run(ctx, cmd),
        Cmd::Completions { shell } => print_completions(shell),
        Cmd::Complete { kind, shell } => Ok(completions::complete(ctx, kind, shell)),
        Cmd::Man { dir } => write_man_pages(ctx, &dir),
        Cmd::Version => version(ctx),
        Cmd::Ls => ls(ctx),
        Cmd::Run {
            label,
            split,
            cwd,
            session,
            env,
            wait,
            command,
        } => run_command(
            ctx,
            RunOpts {
                label,
                split,
                cwd,
                session,
                env,
                wait,
            },
            &command,
        ),
        Cmd::Wait {
            target,
            pane,
            until,
            fresh,
            timeout,
        } => match (until, fresh) {
            (None, false) => do_wait(ctx, &target_or_env(target.or(pane))?, timeout),
            (until, fresh) => {
                attention::wait(ctx, &target_or_env(target.or(pane))?, until, fresh, timeout)
            }
        },
        Cmd::Attention { cmd, agents, all } => attention::run(ctx, cmd, agents, all),
        Cmd::Capture {
            target,
            scrollback,
            lines,
            last_block,
            block,
        } => capture(ctx, target, scrollback, lines, last_block, block),
        Cmd::Blocks { target, last } => blocks(ctx, target, last),
        Cmd::Diff { target } => diff(ctx, target),
        Cmd::Send {
            target,
            text,
            raw,
            enter,
        } => send(ctx, &target, text, raw, enter),
        Cmd::Events { kind, session } => events(ctx, kind, session),
        Cmd::Status { args, reason } => set_status(ctx, &args, reason),
        Cmd::Notify { title, body, pane } => notify(ctx, title, body, pane),
        Cmd::Open { file, browser } => match file {
            Some(f) => open::open_file(ctx, &f),
            None => open::open_gui(ctx, browser),
        },
        Cmd::Do { script } => run_lua_script(ctx, &script),
        Cmd::Api { method } => api_list(ctx, method),
        Cmd::Call { method, params } => raw_call(ctx, &method, &params),
        Cmd::Server { action } => match action.unwrap_or(ServerCmd::Status) {
            ServerCmd::Start {
                port,
                listen,
                tls,
                no_restore,
            } => start_server(ctx, port, listen, tls, no_restore),
            ServerCmd::Stop { force } => stop_server(ctx, force),
            ServerCmd::Restart { program } => restart::run(ctx, program.as_deref()),
            ServerCmd::Status => server_status(ctx),
        },
        Cmd::KillServer { force } => stop_server(ctx, force),
        Cmd::Doctor { fix, no_probe } => doctor::run(ctx, fix, no_probe),
        Cmd::Attach { target, raw } => {
            let target = target_or_env(target)?;
            let c = ctx.connect()?;
            let back = ctx.remote().and_then(|s| connect::way_back(ctx, &s));
            attach::run(c, &target, ctx.home_flag(), raw, back)
        }
        Cmd::New { name, cwd, command } => new_session(ctx, name, cwd, &command),
        Cmd::Split {
            target,
            direction,
            label,
            cwd,
            command,
        } => split(ctx, target, direction, label, cwd, &command),
        Cmd::Tab {
            session,
            title,
            command,
        } => new_tab(ctx, session, title, &command),
        Cmd::Label { target, label } => simple(
            ctx,
            "pane.label",
            json!({ "target": target, "label": label }),
        ),
        Cmd::Close { target } => simple(
            ctx,
            "pane.close",
            json!({ "target": target_or_env(target)? }),
        ),
        Cmd::Focus { target } => simple(ctx, "pane.focus", json!({ "target": target })),
        Cmd::Zoom { target } => simple(
            ctx,
            "pane.zoom",
            json!({ "target": target_or_env(target)? }),
        ),
        Cmd::Restart { target } => simple(
            ctx,
            "pane.restart",
            json!({ "target": target_or_env(target)? }),
        ),
        Cmd::Fork { target, direction } => {
            let mut p = json!({ "target": target_or_env(target)? });
            insert_opt(&mut p, "direction", direction.map(Value::String));
            let res = ctx.call("pane.fork", p)?;
            ctx.out(&res, || pane_line(&res))?;
            Ok(0)
        }
        Cmd::Rename { id, name } => rename(ctx, &id, name),
        Cmd::KillSession { session } => simple(ctx, "session.kill", json!({ "session": session })),
        Cmd::Upload { file } => upload(ctx, &file),
        Cmd::Reload => reload_config(ctx),
    }
}

fn print_completions(shell: completions::ShellArg) -> Result<i32> {
    let script = completions::script(Cli::command(), shell);
    std::io::stdout().lock().write_all(script.as_bytes())?;
    Ok(0)
}

fn write_man_pages(ctx: &Ctx, dir: &std::path::Path) -> Result<i32> {
    let files = man::generate(Cli::command(), dir)?;
    ctx.out(&json!({ "files": files }), || {
        format!("wrote {} man pages to {}", files.len(), dir.display())
    })?;
    Ok(0)
}

/// `lb version`: this binary's version, plus the server's when one is running.
fn version(ctx: &Ctx) -> Result<i32> {
    let server = match ctx.connect_existing() {
        Ok(Some(mut c)) => c.call("server.info", json!({})).ok(),
        _ => None,
    };
    let sv = server.as_ref().and_then(|s| s.get("version")).cloned();
    let v = json!({ "lb": lb_proto::VERSION, "server": sv });
    ctx.out(&v, || {
        let mut s = format!("lb {}", lb_proto::VERSION);
        if let Some(sv) = sv.as_ref().and_then(Value::as_str) {
            s.push_str(&format!("\nladybirdd {sv}"));
        }
        s
    })?;
    Ok(0)
}

fn ls(ctx: &Ctx) -> Result<i32> {
    let st = ctx.call("state.get", json!({}))?;
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    ctx.out(&st, || text::render_ls(&st, &text::Style { color }))?;
    Ok(0)
}

/// The options of `lb run` (everything but the command).
struct RunOpts {
    label: Option<String>,
    split: Option<SplitArg>,
    cwd: Option<String>,
    session: Option<String>,
    env: Vec<String>,
    wait: bool,
}

fn run_command(ctx: &Ctx, o: RunOpts, command: &[String]) -> Result<i32> {
    let mut p = json!({ "command": command_value(command) });
    insert_opt(&mut p, "label", o.label.map(Value::String));
    insert_opt(&mut p, "split", o.split.map(|s| json!(s.as_str())));
    insert_opt(&mut p, "session", o.session.map(Value::String));
    insert_opt(&mut p, "cwd", local_cwd(ctx, o.cwd).map(Value::String));
    if !o.env.is_empty() {
        let mut m = serde_json::Map::new();
        for kv in o.env {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| anyhow!("--env needs KEY=VALUE, got {kv:?}"))?;
            m.insert(k.to_string(), Value::String(v.to_string()));
        }
        insert_opt(&mut p, "env", Some(Value::Object(m)));
    }
    let res = ctx.call("run", p)?;
    if o.wait {
        let id = res
            .pointer("/pane/id")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("run returned no pane id"))?;
        if !ctx.g.json {
            eprintln!("{}", pane_line(&res));
        }
        return do_wait(ctx, id, None);
    }
    ctx.out(&res, || pane_line(&res))?;
    Ok(0)
}

fn capture(
    ctx: &Ctx,
    target: Option<String>,
    scrollback: bool,
    lines: Option<u64>,
    last_block: bool,
    block: Option<u64>,
) -> Result<i32> {
    let mut p = json!({ "target": target_or_env(target)?, "scrollback": scrollback });
    insert_opt(&mut p, "lines", lines.map(|l| json!(l)));
    if last_block {
        insert_opt(&mut p, "block", Some(json!("last")));
    }
    insert_opt(&mut p, "block", block.map(|b| json!(b)));
    let res = ctx.call("pane.capture", p)?;
    ctx.out(&res, || str_of(&res, "text").to_string())?;
    Ok(0)
}

fn blocks(ctx: &Ctx, target: Option<String>, last: Option<u64>) -> Result<i32> {
    let mut p = json!({ "target": target_or_env(target)? });
    insert_opt(&mut p, "last", last.map(|l| json!(l)));
    let res = ctx.call("pane.blocks", p)?;
    ctx.out(&res, || text::render_blocks(&res))?;
    Ok(0)
}

/// `lb diff`: the last block's output, when it looks like a unified diff.
fn diff(ctx: &Ctx, target: Option<String>) -> Result<i32> {
    let p = json!({ "target": target_or_env(target)?, "block": "last", "scrollback": true });
    let res = ctx.call("pane.capture", p)?;
    let Some(diff) = text::extract_diff(str_of(&res, "text")) else {
        bail!("the last command output does not look like a unified diff");
    };
    ctx.out(&json!({ "diff": diff }), || diff.clone())?;
    Ok(0)
}

/// `lb send`: `-` reads stdin; otherwise escapes are decoded unless `--raw`.
fn send(ctx: &Ctx, target: &str, text: String, raw: bool, enter: bool) -> Result<i32> {
    let mut bytes = if text == "-" {
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b)?;
        b
    } else if raw {
        text.into_bytes()
    } else {
        text::unescape(&text)
    };
    if enter {
        bytes.push(b'\r');
    }
    let n = bytes.len();
    send_bytes(ctx, target, bytes)?;
    ctx.out(&json!({ "sent": n }), String::new)?;
    Ok(0)
}

/// `lb events`: one JSON event per line until the server goes away.
fn events(ctx: &Ctx, kind: Vec<String>, session: Option<String>) -> Result<i32> {
    let mut c = ctx.connect()?;
    let mut p = json!({});
    if !kind.is_empty() {
        insert_opt(&mut p, "kinds", Some(json!(kind)));
    }
    insert_opt(&mut p, "session", session.map(Value::String));
    c.call("events.subscribe", p)?;
    let mut o = std::io::stdout().lock();
    while let Some(msg) = c.recv()? {
        if let Incoming::Json(v) = msg
            && v.get("event").is_some()
        {
            serde_json::to_writer(&mut o, &v)?;
            o.write_all(b"\n")?;
            o.flush()?;
        }
    }
    Ok(0)
}

fn set_status(ctx: &Ctx, args: &[String], reason: Option<String>) -> Result<i32> {
    let (target, state) = match args {
        [s] => (target_or_env(None)?, s.clone()),
        [t, s] => (t.clone(), s.clone()),
        _ => bail!("usage: lb status [TARGET] STATE"),
    };
    if !matches!(
        state.as_str(),
        "idle" | "working" | "waiting" | "done" | "failed"
    ) {
        bail!("state must be one of idle, working, waiting, done, failed");
    }
    let mut p = json!({ "target": target, "state": state });
    insert_opt(&mut p, "reason", reason.map(Value::String));
    let res = ctx.call("status.set", p)?;
    ctx.out(&res, String::new)?;
    Ok(0)
}

fn notify(ctx: &Ctx, title: String, body: String, pane: Option<String>) -> Result<i32> {
    let mut p = json!({ "title": title, "body": body });
    let pane = pane.or_else(|| {
        std::env::var("LADYBIRD_PANE")
            .ok()
            .filter(|s| !s.is_empty())
    });
    insert_opt(&mut p, "target", pane.map(Value::String));
    let res = ctx.call("notify", p)?;
    ctx.out(&res, String::new)?;
    Ok(0)
}

/// `lb do SCRIPT`: run a Lua chunk with the init.lua API on the server.
fn run_lua_script(ctx: &Ctx, script: &std::path::Path) -> Result<i32> {
    let source =
        std::fs::read_to_string(script).with_context(|| format!("reading {}", script.display()))?;
    // `lua.exec { code }` runs the chunk with the init.lua API; its return value is `result`.
    let res = ctx
        .call("lua.exec", json!({ "code": source }))
        .map_err(|e| match e.downcast_ref::<ServerError>() {
            Some(se) if se.code == "not_found" && se.message.contains("lua.exec") => {
                anyhow!("this server cannot run Lua scripts (upgrade ladybirdd)")
            }
            _ => e,
        })?;
    ctx.out(&res, || match res.get("result") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    })?;
    Ok(0)
}

/// `lb api [METHOD]`: the server's method list, or one method's parameters.
fn api_list(ctx: &Ctx, method: Option<String>) -> Result<i32> {
    let res = ctx.call("api.list", json!({}))?;
    let empty = Vec::new();
    let methods = res
        .get("methods")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    match method {
        Some(m) => {
            let found = methods
                .iter()
                .find(|x| x.get("name").and_then(Value::as_str) == Some(m.as_str()))
                .ok_or_else(|| anyhow!("no such method: {m}"))?;
            ctx.out(found, || {
                serde_json::to_string_pretty(found).unwrap_or_default()
            })?;
        }
        None => ctx.out(&res, || {
            let w = methods
                .iter()
                .map(|x| str_of(x, "name").len())
                .max()
                .unwrap_or(0);
            let list: String = methods
                .iter()
                .map(|x| format!("{:<w$}  {}\n", str_of(x, "name"), str_of(x, "summary")))
                .collect();
            text::clean(&list)
        })?,
    }
    Ok(0)
}

/// `lb call METHOD JSON`: the raw API; always prints JSON.
fn raw_call(ctx: &Ctx, method: &str, params: &str) -> Result<i32> {
    let p: Value = serde_json::from_str(params).context("params must be JSON")?;
    let res = ctx.call(method, p)?;
    if ctx.g.json {
        println!("{res}");
    } else {
        println!("{}", serde_json::to_string_pretty(&res)?);
    }
    Ok(0)
}

fn start_server(
    ctx: &Ctx,
    port: Option<u16>,
    listen: Option<String>,
    tls: bool,
    no_restore: bool,
) -> Result<i32> {
    if ctx.remote().is_some() {
        bail!("lb server start only manages a local server");
    }
    let home = ctx.home()?;
    if home::try_connect_local(&home).is_some() {
        ctx.out(&json!({ "started": false, "running": true }), || {
            "already running".into()
        })?;
        return Ok(0);
    }
    let mut args = Vec::new();
    if let Some(p) = port {
        args.extend(["--port".to_string(), p.to_string()]);
    }
    if let Some(l) = listen {
        args.extend(["--listen".to_string(), l]);
    }
    if no_restore {
        args.push("--no-restore".into());
    }
    if tls {
        args.push("--tls".into());
    }
    let started = home::spawn_server(&home, &args)?;
    let mut c = home::wait_for_server(&home, started, home::START_TIMEOUT)?;
    let info = c.call("server.info", json!({}))?;
    ctx.out(&info, || {
        format!(
            "started ladybirdd (pid {})",
            info.get("pid").unwrap_or(&Value::Null)
        )
    })?;
    Ok(0)
}

/// `lb server status`: exit 3 when no server is running.
fn server_status(ctx: &Ctx) -> Result<i32> {
    let Some(mut c) = ctx.connect_existing()? else {
        ctx.out(&json!({ "running": false }), || "not running".into())?;
        return Ok(3);
    };
    let mut info = c.call("server.info", json!({}))?;
    // TLS identity of a local server, for checking a client's pin out of band.
    let sf = match ctx.remote() {
        None => home::read_server_file(&ctx.home()?),
        Some(_) => None,
    };
    if let (Some(sf), Some(m)) = (&sf, info.as_object_mut()) {
        m.insert("port".into(), json!(sf.port));
        m.insert("tls".into(), json!(sf.tls));
        m.insert("fingerprint".into(), json!(sf.fingerprint));
    }
    ctx.out(&info, || {
        let g = |k: &str| match info.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        };
        let mut s = format!(
            "running  ladybirdd {}  pid {}  up {}s\nhome     {}\nhost     {}",
            g("version"),
            g("pid"),
            g("uptime_s"),
            g("home"),
            g("hostname")
        );
        if info["save_error"].is_string() {
            s.push_str(&format!("\nsaving   FAILS: {}", g("save_error")));
        }
        if let Some(sf) = &sf {
            match &sf.fingerprint {
                Some(fp) if sf.tls => s.push_str(&format!(
                    "\nport     {} (TLS, wss://)\ncert     {fp}",
                    sf.port
                )),
                _ => s.push_str(&format!("\nport     {} (loopback, ws://)", sf.port)),
            }
        }
        s
    })?;
    Ok(0)
}

fn new_session(
    ctx: &Ctx,
    name: Option<String>,
    cwd: Option<String>,
    command: &[String],
) -> Result<i32> {
    let mut p = json!({});
    insert_opt(&mut p, "name", name.map(Value::String));
    insert_opt(&mut p, "cwd", local_cwd(ctx, cwd).map(Value::String));
    insert_opt(&mut p, "command", command_value(command));
    let res = ctx.call("session.create", p)?;
    ctx.out(&res, || {
        format!(
            "{} {}",
            res.pointer("/session/id")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            res.pointer("/pane/id")
                .and_then(Value::as_str)
                .unwrap_or("?")
        )
    })?;
    Ok(0)
}

fn split(
    ctx: &Ctx,
    target: Option<String>,
    direction: String,
    label: Option<String>,
    cwd: Option<String>,
    command: &[String],
) -> Result<i32> {
    if !matches!(direction.as_str(), "right" | "left" | "below" | "above") {
        bail!("direction must be right, left, below or above");
    }
    let mut p = json!({ "target": target_or_env(target)?, "direction": direction });
    insert_opt(&mut p, "label", label.map(Value::String));
    insert_opt(&mut p, "cwd", cwd.map(Value::String));
    insert_opt(&mut p, "command", command_value(command));
    let res = ctx.call("pane.split", p)?;
    ctx.out(&res, || pane_line(&res))?;
    Ok(0)
}

/// `lb tab`: a new tab in SESSION, or in the first session.
fn new_tab(
    ctx: &Ctx,
    session: Option<String>,
    title: Option<String>,
    command: &[String],
) -> Result<i32> {
    let mut conn = ctx.connect()?;
    let session = match session {
        Some(s) => s,
        None => {
            let st = conn.call("state.get", json!({}))?;
            st.pointer("/sessions/0/id")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("no session; create one with lb new"))?
                .to_string()
        }
    };
    let mut p = json!({ "session": session });
    insert_opt(&mut p, "title", title.map(Value::String));
    insert_opt(&mut p, "command", command_value(command));
    let res = conn.call("tab.create", p)?;
    ctx.out(&res, || {
        format!(
            "{} {}",
            res.pointer("/tab/id")
                .and_then(Value::as_str)
                .unwrap_or("?"),
            res.pointer("/pane/id")
                .and_then(Value::as_str)
                .unwrap_or("?")
        )
    })?;
    Ok(0)
}

/// `lb rename ID NAME`: `tN` is a tab, anything else a session.
fn rename(ctx: &Ctx, id: &str, name: String) -> Result<i32> {
    let is_tab = id
        .strip_prefix('t')
        .is_some_and(|n| n.parse::<u64>().is_ok());
    if is_tab {
        simple(ctx, "tab.rename", json!({ "tab": id, "title": name }))
    } else {
        simple(
            ctx,
            "session.rename",
            json!({ "session": id, "name": name }),
        )
    }
}

/// `lb reload`: exit 1 when the new config has an error.
fn reload_config(ctx: &Ctx) -> Result<i32> {
    let res = ctx.call("config.reload", json!({}))?;
    let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
    ctx.out(&res, || {
        if ok {
            "config reloaded".into()
        } else {
            format!("config error: {}", str_of(&res, "error"))
        }
    })?;
    Ok(if ok { 0 } else { 1 })
}

fn simple(ctx: &Ctx, method: &str, p: Value) -> Result<i32> {
    let res = ctx.call(method, p)?;
    ctx.out(&res, String::new)?;
    Ok(0)
}

/// Uploads in chunks (`fs.upload` chunked mode) so any size stays under the frame cap.
fn upload(ctx: &Ctx, file: &std::path::Path) -> Result<i32> {
    let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "upload".into());
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut conn = ctx.connect()?;
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![&data[..]]
    } else {
        data.chunks(SEND_CHUNK).collect()
    };
    let last = chunks.len() - 1;
    let mut upload_id: Option<Value> = None;
    let mut res = Value::Null;
    for (i, chunk) in chunks.into_iter().enumerate() {
        let more = i < last;
        let mut p = json!({ "data_b64": b64.encode(chunk) });
        match &upload_id {
            None => insert_opt(&mut p, "name", Some(json!(name))),
            Some(id) => insert_opt(&mut p, "upload_id", Some(id.clone())),
        }
        if more || upload_id.is_some() {
            insert_opt(&mut p, "more", Some(json!(more)));
        }
        res = conn.call("fs.upload", p)?;
        if upload_id.is_none() {
            upload_id = res.get("upload_id").cloned();
            if more && upload_id.is_none() {
                bail!("server does not support chunked uploads; file too large");
            }
        }
    }
    ctx.out(&res, || str_of(&res, "path").to_string())?;
    Ok(0)
}

fn stop_server(ctx: &Ctx, force: bool) -> Result<i32> {
    let Some(mut c) = ctx.connect_existing()? else {
        ctx.out(&json!({ "stopped": false, "running": false }), || {
            "not running".into()
        })?;
        return Ok(0);
    };
    let info = c.call("server.info", json!({})).ok();
    if let Some(e) = info.as_ref().and_then(|i| i["save_error"].as_str())
        && !force
    {
        bail!(
            "the server cannot save right now ({e}), so stopping it would lose the latest \
             changes. Free some space and try again, or use --force"
        );
    }
    if let Err(e) = c.call("server.stop", json!({})) {
        // The server may close the socket before answering; that is success too.
        if e.is::<ServerError>() {
            // Fall back to SIGTERM for servers without server.stop (local only).
            #[cfg(unix)]
            {
                let pid = info
                    .as_ref()
                    .and_then(|i| i.get("pid"))
                    .and_then(Value::as_i64)
                    .and_then(|p| rustix::process::Pid::from_raw(p as i32));
                match (ctx.remote(), pid) {
                    (None, Some(pid)) => {
                        rustix::process::kill_process(pid, rustix::process::Signal::TERM)
                            .context("sending SIGTERM to ladybirdd")?
                    }
                    _ => return Err(e),
                }
            }
            #[cfg(windows)]
            {
                let pid = info
                    .as_ref()
                    .and_then(|i| i.get("pid"))
                    .and_then(Value::as_u64)
                    .and_then(|p| u32::try_from(p).ok())
                    .filter(|&p| p > 0);
                match (ctx.remote(), pid) {
                    (None, Some(pid)) => windows::terminate_process(pid)?,
                    _ => return Err(e),
                }
            }
        }
    }
    drop(c);
    if ctx.remote().is_none() {
        let home = ctx.home()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while home::try_connect_local(&home).is_some() {
            if std::time::Instant::now() > deadline {
                bail!("server still running after 5 s");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    ctx.out(&json!({ "stopped": true }), || "stopped".into())?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_shapes() {
        assert_eq!(command_value(&[]), None);
        assert_eq!(
            command_value(&["make test".into()]),
            Some(json!("make test"))
        );
        assert_eq!(
            command_value(&["ls".into(), "-la".into()]),
            Some(json!(["ls", "-la"]))
        );
    }

    #[test]
    fn exit_codes() {
        assert_eq!(wait_exit_code(&json!({"exit_code": 3})), 3);
        assert_eq!(
            wait_exit_code(&json!({"exit_code": null, "status": {"state": "failed"}})),
            1
        );
        assert_eq!(wait_exit_code(&json!({"status": {"state": "done"}})), 0);
    }

    /// Every `lb` line in a shell block of the README and docs is one this program understands.
    /// Lines that describe syntax (`[--x]`, `a|b`, `...`) are not commands.
    #[test]
    fn commands_in_the_docs_parse() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = vec![
            root.join("README.md"),
            root.join("skills/ladybird/SKILL.md"),
        ];
        for e in std::fs::read_dir(root.join("docs")).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // cli.md is generated from this program.
            if name.ends_with(".md") && name != "cli.md" {
                files.push(e.path());
            }
        }
        let (mut seen, mut bad) = (0, Vec::new());
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            let (mut inside, mut shell) = (false, false);
            for line in text.replace("\\\n", " ").lines() {
                if let Some(tag) = line.trim_start().strip_prefix("```") {
                    inside = !inside;
                    shell = inside && matches!(tag.trim(), "" | "sh" | "bash" | "zsh" | "console");
                    continue;
                }
                let line = line.trim_start().trim_start_matches("$ ");
                if !shell || !line.starts_with("lb ") {
                    continue;
                }
                let mut words = lb_common::open::split_shell_words(line);
                if let Some(n) = words.iter().position(|w| w.starts_with('#')) {
                    words.truncate(n);
                }
                if words.iter().any(|w| {
                    w.starts_with('[')
                        || w.ends_with("...")
                        || (w.contains('|') && w.len() > 1 && !w.contains(' '))
                }) {
                    continue;
                }
                for cmd in words.split(|w| matches!(w.as_str(), "&&" | "|" | ";")) {
                    if cmd.first().map(String::as_str) != Some("lb") {
                        continue;
                    }
                    seen += 1;
                    let cmd = cmd.iter().map(|w| if w == "ID" { "1" } else { w });
                    if let Err(e) = Cli::try_parse_from(cmd)
                        && e.use_stderr()
                    {
                        bad.push(format!("{}: {line}\n{e}", f.display()));
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
        assert!(seen > 80, "only {seen} commands found");
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let c = Cli::try_parse_from([
            "lb", "run", "--label", "t", "--split", "below", "--", "cargo", "test",
        ])
        .unwrap();
        assert!(matches!(c.cmd, Cmd::Run { ref command, .. } if command.len() == 2));
        let c = Cli::try_parse_from(["lb", "--json", "status", "working", "-r", "x"]).unwrap();
        assert!(c.g.json);
        let c = Cli::try_parse_from(["lb", "capture", "p1", "--last-block"]).unwrap();
        assert!(matches!(
            c.cmd,
            Cmd::Capture {
                last_block: true,
                ..
            }
        ));
        assert!(
            Cli::try_parse_from(["lb", "capture", "p1", "--last-block", "--block", "3"]).is_err()
        );
    }
}
