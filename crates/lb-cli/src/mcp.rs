//! `lb mcp`: a Model Context Protocol server on stdio, so any coding agent (Claude Code, Codex,
//! Gemini CLI, Antigravity, ...) can drive Ladybird: list panes, run commands in new panes and
//! splits, wait, capture output, type into panes, set status, notify and fork.
//!
//! Dual-era, per the MCP spec 2026-07-28:
//! - **modern** clients put `io.modelcontextprotocol/protocolVersion` (and capabilities) in every
//!   request's `_meta`, may call `server/discover`, and get `resultType` in results;
//! - **legacy** clients (2025-11-25 and earlier) open with `initialize`.
//!
//! Framing: one JSON-RPC 2.0 message per line on stdin/stdout, nothing else on stdout (logs go
//! to stderr). EOF on stdin ends the server. Each `tools/call` runs on its own thread with its own
//! server connection, so a long `wait` never blocks a `capture`. No dependencies beyond the CLI's.

use crate::conn::ServerError;
use crate::{Ctx, insert_opt};
use anyhow::{Result, anyhow, bail};
use clap::Args;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Args)]
pub struct McpArgs {
    /// Only expose tools that read (list_panes, capture, search_history, ...), none that run or type.
    #[arg(long)]
    pub read_only: bool,
}

/// Modern revisions (per-request metadata).
const MODERN: &[&str] = &["2026-07-28"];
/// Legacy revisions (initialize handshake), newest first.
const LEGACY: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Concurrent tool calls; more are refused rather than queued without bound.
const MAX_INFLIGHT: usize = 32;
/// Text returned by capture-like tools is cut to its last this-many bytes.
const MAX_TEXT: usize = 100 * 1024;

const INSTRUCTIONS: &str = "Ladybird is the terminal multiplexer this agent may be running in. \
Panes are addressed by id (p3) or unique label. Use run to start commands or other agents in new \
panes or splits (wait: true returns their output), wait to block until a pane finishes or reaches \
a status, capture to read output (block: \"last\" = the last command's output), send to type into \
a pane, attention to see panes that need the user (waiting, stalled, finished, unread), \
pending_prompts to see agents waiting on a permission prompt, fork_pane to branch a pane \
in the session tree, and set_status / notify to report your own progress. fleet_run gives one task \
to several agents in separate worktrees; fleet_compare and fleet_pick choose the best result. Tools act on the user's \
real terminals: send and run execute input there.";

fn server_info() -> Value {
    json!({ "name": "ladybird", "title": "Ladybird", "version": lb_proto::VERSION })
}

struct Out(Mutex<std::io::Stdout>);

impl Out {
    fn send(&self, v: &Value) {
        // serde_json escapes control characters, so a message is always exactly one line.
        let mut line = v.to_string();
        line.push('\n');
        let mut o = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if o.write_all(line.as_bytes())
            .and_then(|_| o.flush())
            .is_err()
        {
            // stdout gone: the client hung up.
            std::process::exit(0);
        }
    }
}

struct State {
    out: Out,
    g: crate::Global,
    read_only: bool,
    cancelled: Mutex<HashSet<String>>,
    inflight: AtomicUsize,
}

pub fn run(ctx: &Ctx, a: McpArgs) -> Result<i32> {
    let st = Arc::new(State {
        out: Out(Mutex::new(std::io::stdout())),
        g: ctx.g.clone(),
        read_only: a.read_only,
        cancelled: Mutex::new(HashSet::new()),
        inflight: AtomicUsize::new(0),
    });
    let stdin = std::io::stdin();
    let mut lines = stdin.lock();
    let mut buf = String::new();
    loop {
        buf.clear();
        match lines.read_line(&mut buf) {
            Ok(0) => return Ok(0),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                st.out
                    .send(&error_msg(&Value::Null, PARSE_ERROR, "invalid UTF-8", None));
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => handle(&st, v),
            Err(e) => st.out.send(&error_msg(
                &Value::Null,
                PARSE_ERROR,
                &format!("parse error: {e}"),
                None,
            )),
        }
    }
}

fn error_msg(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({ "code": code, "message": message });
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": e })
}

/// Requested modern version of a request, if it carries modern metadata.
fn modern_version(params: &Value) -> Option<&str> {
    params
        .get("_meta")
        .and_then(|m| m.get(META_VERSION))
        .and_then(Value::as_str)
}

fn handle(st: &Arc<State>, v: Value) {
    let Some(obj) = v.as_object() else {
        let msg = if v.is_array() {
            "batches are not supported"
        } else {
            "a message must be a JSON object"
        };
        st.out
            .send(&error_msg(&Value::Null, INVALID_REQUEST, msg, None));
        return;
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        // A response from the client (we never send requests) or garbage: ignore responses.
        if id.is_some() && !obj.contains_key("result") && !obj.contains_key("error") {
            st.out.send(&error_msg(
                id.as_ref().unwrap_or(&Value::Null),
                INVALID_REQUEST,
                "missing method",
                None,
            ));
        }
        return;
    };
    let params = obj.get("params").cloned().unwrap_or(json!({}));
    let Some(id) = id else {
        notification(st, method, &params);
        return;
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        st.out.send(&error_msg(
            &Value::Null,
            INVALID_REQUEST,
            "id must be a string or an integer",
            None,
        ));
        return;
    }
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        st.out.send(&error_msg(
            &id,
            INVALID_REQUEST,
            "jsonrpc must be \"2.0\"",
            None,
        ));
        return;
    }
    if !params.is_object() {
        st.out.send(&error_msg(
            &id,
            INVALID_PARAMS,
            "params must be an object",
            None,
        ));
        return;
    }

    // Era: modern metadata wins; `initialize` selects legacy semantics for this process.
    let modern = match modern_version(&params) {
        Some(v) if MODERN.contains(&v) => {
            if params
                .get("_meta")
                .and_then(|m| m.get(META_CAPS))
                .is_none_or(|c| !c.is_object())
            {
                st.out.send(&error_msg(
                    &id,
                    INVALID_PARAMS,
                    &format!("missing _meta[\"{META_CAPS}\"]"),
                    None,
                ));
                return;
            }
            true
        }
        Some(v) if method != "initialize" => {
            st.out.send(&error_msg(
                &id,
                UNSUPPORTED_VERSION,
                "Unsupported protocol version",
                Some(json!({ "supported": supported(), "requested": v })),
            ));
            return;
        }
        _ => false,
    };

    let reply = |r: Result<Value, (i64, String)>| {
        st.out.send(&match r {
            Ok(mut res) => {
                if modern && let Some(o) = res.as_object_mut() {
                    o.insert("resultType".into(), json!("complete"));
                    let meta = o.entry("_meta").or_insert_with(|| json!({}));
                    if let Some(m) = meta.as_object_mut() {
                        m.insert(META_SERVER.into(), server_info());
                    }
                }
                json!({ "jsonrpc": "2.0", "id": id, "result": res })
            }
            Err((code, msg)) => error_msg(&id, code, &msg, None),
        })
    };

    match method {
        "initialize" => reply(Ok(initialize(&params))),
        "server/discover" => reply(Ok(json!({
            "supportedVersions": supported(),
            "capabilities": { "tools": { "listChanged": false } },
            "instructions": INSTRUCTIONS,
            "_meta": { META_SERVER: server_info() },
        }))),
        "ping" => reply(Ok(json!({}))),
        "tools/list" => reply(Ok(json!({ "tools": tools(st.read_only) }))),
        "tools/call" => tools_call(st, id, params, modern),
        _ => reply(Err((
            METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        ))),
    }
}

fn supported() -> Vec<&'static str> {
    MODERN.iter().chain(LEGACY).copied().collect()
}

fn initialize(p: &Value) -> Value {
    let requested = p.get("protocolVersion").and_then(Value::as_str);
    // Legacy negotiation: echo a version we support, else offer our newest legacy one.
    let version = requested
        .filter(|v| LEGACY.contains(v))
        .unwrap_or(LEGACY[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": server_info(),
        "instructions": INSTRUCTIONS,
    })
}

fn notification(st: &State, method: &str, p: &Value) {
    if method == "notifications/cancelled"
        && let Some(rid) = p.get("requestId")
    {
        st.cancelled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(rid.to_string());
    }
    // notifications/initialized and anything else: nothing to do.
}

// ---------------------------------------------------------------- tools

fn s(t: &str) -> Value {
    json!({ "type": "string", "description": t })
}
fn int(t: &str) -> Value {
    json!({ "type": "integer", "description": t })
}
fn boolean(t: &str) -> Value {
    json!({ "type": "boolean", "description": t })
}
fn enum_s(t: &str, vals: &[&str]) -> Value {
    json!({ "type": "string", "enum": vals, "description": t })
}

const TARGET: &str = "Pane id (p3) or label";
const STATES: &[&str] = &["idle", "working", "waiting", "done", "failed"];

struct Tool {
    name: &'static str,
    title: &'static str,
    read_only: bool,
    description: &'static str,
    props: fn() -> Value,
    required: &'static [&'static str],
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "list_panes",
        title: "List panes",
        read_only: true,
        description: "Every pane with its session, tab, label, title, cwd, command, agent, \
            status (idle/working/waiting/done/failed), git branch, fork lineage and its last \
            command blocks.",
        props: || {
            json!({
                "session": s("Only this session (id or name)"),
                "blocks": int("Last command blocks per pane, 0-10 (default 1)"),
            })
        },
        required: &[],
    },
    Tool {
        name: "run",
        title: "Run in a new pane",
        read_only: false,
        description: "Run a command in a new pane: a new tab, or a split of a pane. Returns the \
            pane id. With wait: true, waits for it to finish and returns exit code and output. \
            Use it to start builds, tests, servers or other coding agents.",
        props: || {
            json!({
                "command": s("Shell command line, e.g. \"cargo test\" (or use argv)"),
                "argv": { "type": "array", "items": { "type": "string" },
                          "description": "Program and arguments, run without a shell" },
                "label": s("Unique name for the new pane"),
                "split": enum_s("Where: a split of `target` (or the active pane), or a new tab (default)",
                    &["right", "left", "below", "above", "tab"]),
                "target": s("Pane to split (default: the active pane)"),
                "cwd": s("Working directory (default: this agent's directory)"),
                "session": s("Session id or name"),
                "env": { "type": "object", "additionalProperties": { "type": "string" },
                         "description": "Extra environment variables" },
                "wait": boolean("Wait for the command to finish and return its output"),
                "timeout_s": int("With wait: give up after this many seconds (default 600)"),
            })
        },
        required: &[],
    },
    Tool {
        name: "wait",
        title: "Wait for a pane",
        read_only: true,
        description: "Block until a pane's command exits or its status becomes done/failed. \
            With until: exit (process exit only), idle (not working), prompt (ready for input: a \
            shell prompt, or an agent or command asking); with fresh, only a command that ends \
            after the last send to the pane (or after this call) counts. With states, wait until the \
            status is one of them instead (e.g. [\"waiting\",\"done\",\"failed\"] for an agent).",
        props: || {
            json!({
                "target": s(TARGET),
                "until": enum_s("What to wait for (default done)", &["done", "exit", "idle", "prompt"]),
                "fresh": boolean("Ignore the current state: wait for the command just sent, or the next one, to end"),
                "states": { "type": "array", "items": { "type": "string", "enum": STATES },
                            "description": "Return when the status is one of these" },
                "timeout_s": int("Give up after this many seconds (default 600, max 3600)"),
            })
        },
        required: &["target"],
    },
    Tool {
        name: "capture",
        title: "Capture pane output",
        read_only: true,
        description: "Read a pane's text without escapes: the last N lines (default 100), the \
            visible screen, or one command's output (block: \"last\" or a block id; needs shell \
            integration).",
        props: || {
            json!({
                "target": s(TARGET),
                "lines": int("Last N lines, scrollback included (default 100)"),
                "block": s("\"last\" or a block id: only that command's output"),
                "screen": boolean("Only the visible screen"),
            })
        },
        required: &["target"],
    },
    Tool {
        name: "send",
        title: "Type into a pane",
        read_only: false,
        description: "Send keystrokes to a pane, exactly as if typed: this is input to the \
            program running there (a shell runs it as a command; an agent takes it as an answer \
            or a prompt).",
        props: || {
            json!({
                "target": s(TARGET),
                "text": s("Text to type"),
                "enter": boolean("Press enter after the text"),
                "escapes": boolean("Interpret \\n \\r \\t \\e \\xNN (e.g. \\x03 = ctrl+c)"),
            })
        },
        required: &["target", "text"],
    },
    Tool {
        name: "set_status",
        title: "Set pane status",
        read_only: false,
        description: "Report a pane's status (default: the pane this agent runs in): working, \
            waiting (needs the user), done, failed or idle, with a short reason.",
        props: || {
            json!({
                "state": enum_s("New state", STATES),
                "reason": s("Short explanation shown next to the status"),
                "target": s("Pane (default: this agent's own pane, $LADYBIRD_PANE)"),
            })
        },
        required: &["state"],
    },
    Tool {
        name: "notify",
        title: "Notify the user",
        read_only: false,
        description: "Show the user a notification in the Ladybird window (activity list and \
            badges). It becomes a desktop notification only if the user turned notifications on.",
        props: || {
            json!({
                "title": s("Title"),
                "body": s("Body"),
                "target": s("Pane it is about (default: this agent's own pane)"),
            })
        },
        required: &["title"],
    },
    Tool {
        name: "fork_pane",
        title: "Fork a pane",
        read_only: false,
        description: "Branch a pane in the session tree: a new split in the same directory. Claude \
            Code and Codex go on in a copy of the pane's conversation, any other program runs \
            again. The new pane waits with the reason \"which conversation?\" when the user has to \
            choose the one to copy. Records parent, fork point and branch label.",
        props: || {
            json!({
                "target": s("Pane to fork (default: this agent's own pane)"),
                "label": s("Branch name; also the new pane's label"),
                "direction": enum_s("Split direction (default right)", &["right", "left", "below", "above"]),
                "block": s("Fork point: \"last\" (default) or a block id"),
            })
        },
        required: &[],
    },
    Tool {
        name: "session_tree",
        title: "Session tree",
        read_only: true,
        description: "The fork tree of each session: which pane was forked from which, at which \
            command block, with branch labels.",
        props: || json!({ "session": s("Only this session (id or name)") }),
        required: &[],
    },
    Tool {
        name: "attention",
        title: "Panes that need the user",
        read_only: true,
        description: "Panes waiting on the user or with news: need (approval = an agent asks, \
            input = a command prompts, stalled = a command is quiet for long, bell, prompt = a \
            shell is idle), unread output, bell, finished (exit code), with status, last line \
            and seconds in the current status.",
        props: || {
            json!({
                "agents": boolean("Only agent panes"),
                "all": boolean("Every pane, not only the ones that need the user"),
            })
        },
        required: &[],
    },
    Tool {
        name: "ack_attention",
        title: "Mark a pane seen",
        read_only: false,
        description: "Clear a pane's unread, bell and finished marks (as if the user looked at it).",
        props: || json!({ "target": s(TARGET) }),
        required: &["target"],
    },
    Tool {
        name: "pending_prompts",
        title: "Pending agent prompts",
        read_only: true,
        description: "Agents waiting on the user (permission prompts) with the prompt text. When \
            `missing` is set, part of the question is not there: capture the pane before you answer. \
            Answer one with send (e.g. text \"1\").",
        props: || json!({}),
        required: &[],
    },
    Tool {
        name: "spawn_agent",
        title: "Spawn a coding agent",
        read_only: false,
        description: "Start a coding agent (claude, codex, gemini, agy) in a new pane with its \
            first prompt and resume rule. With worktree, it gets its own git worktree on a new \
            branch lb/NAME, so parallel agents never share a checkout. Finish it with \
            finish_agent.",
        props: || {
            json!({
                "kind": enum_s("Agent", &["claude", "codex", "gemini", "agy"]),
                "prompt": s("First prompt"),
                "label": s("Unique pane label"),
                "split": enum_s("Where (default tab)", &["right", "left", "below", "above", "tab"]),
                "target": s("Pane to split"),
                "cwd": s("Working directory / repository (default: the agent's own directory)"),
                "session": s("Session id or name"),
                "worktree": { "type": ["boolean", "string"], "description": "true, or a worktree name: run in a new git worktree" },
                "base": s("Commit or branch the worktree starts from (default HEAD)"),
                "bin": s("Executable to run instead of the agent's default name (wrappers)"),
                "args": { "type": "array", "items": { "type": "string" }, "description": "Extra agent arguments" },
            })
        },
        required: &["kind"],
    },
    Tool {
        name: "finish_agent",
        title: "Finish an agent's worktree",
        read_only: false,
        description: "Finish the worktree of an agent started with worktree: merge its branch, \
            push it and open a PR (needs gh), or discard it. mode report (default) only shows \
            commits ahead and uncommitted files. Discard refuses unmerged work unless force.",
        props: || {
            json!({
                "target": s("Agent pane id or label, or the worktree name"),
                "mode": enum_s("What to do (default report)", &["report", "merge", "pr", "discard"]),
                "into": s("Target branch (default: the main checkout's branch)"),
                "commit": s("Commit uncommitted changes first with this message (\"\" for the default)"),
                "keep": boolean("Keep the worktree after merge or pr"),
                "force": boolean("Discard unmerged work; finish while the agent still works"),
            })
        },
        required: &["target"],
    },
    Tool {
        name: "plan_run",
        title: "Run a plan",
        read_only: false,
        description: "Start a plan in the background: a DAG of tasks (shell commands or agents) \
            that run in panes as their dependencies succeed, with timeouts, retries and success \
            criteria. Pass the TOML text (plan) or a file (path). Returns the plan id; follow it \
            with plan_status.",
        props: || {
            json!({
                "plan": s("Plan TOML text ([[task]] id, command|agent+prompt, depends_on, ...)"),
                "path": s("Plan file (instead of plan)"),
                "cwd": s("Directory relative paths in an inline plan resolve against"),
            })
        },
        required: &[],
    },
    Tool {
        name: "plan_status",
        title: "Plan status",
        read_only: true,
        description: "State of a plan and each of its tasks (pending, running, succeeded, failed, \
            skipped, cancelled), with pane, attempt and reason. Default: the newest plan.",
        props: || json!({ "id": s("Plan id (default: the newest)") }),
        required: &[],
    },
    Tool {
        name: "search_history",
        title: "Search command history",
        read_only: true,
        description: "Search the shell command history recorded from every pane (shell \
            integration): command, cwd, exit code, start time, duration, pane, session, host, \
            git branch, and optionally the first and last lines of each command's output. \
            Newest first. Use it to find how something was built, run or fixed before.",
        props: || {
            json!({
                "query": s("Terms that must all appear in the command (case-insensitive substring)"),
                "regex": boolean("Treat query as a regular expression"),
                "output": boolean("Also match and return the stored output lines"),
                "cwd": s("Only commands run in this directory"),
                "under": boolean("With cwd: include subdirectories"),
                "failed": boolean("Only failed commands (non-zero exit)"),
                "exit": int("Only this exit code"),
                "since": s("Only newer than this: 30m, 2h, 7d, 1w, or unix seconds"),
                "unique": boolean("One entry per distinct command (latest run)"),
                "limit": int("Most entries (default 20, max 200)"),
            })
        },
        required: &[],
    },
    Tool {
        name: "search_scrollback",
        title: "Search live scrollback",
        read_only: true,
        description: "Regex search over the live scrollback of every pane on this server. \
            Returns pane, absolute line, column and the matching line.",
        props: || {
            json!({
                "pattern": s("Regular expression (case-insensitive unless case_sensitive)"),
                "case_sensitive": boolean("Match case"),
                "literal": boolean("The pattern is plain text"),
                "limit": int("Most matches (default 50, max 500)"),
            })
        },
        required: &["pattern"],
    },
    Tool {
        name: "plan_cancel",
        title: "Cancel a plan",
        read_only: false,
        description: "Cancel a running plan: its running task panes are closed and pending tasks \
            never start.",
        props: || json!({ "id": s("Plan id") }),
        required: &["id"],
    },
    Tool {
        name: "fleet_run",
        title: "Give one task to several agents",
        read_only: false,
        description: "Start the same prompt in several coding agents at once, each in its own git \
            worktree and branch from one base commit, optionally with a check command that runs \
            in each worktree when its agent is done. Returns the fleet; follow it with \
            fleet_show (wait: true), look at the results with fleet_compare, and merge one with \
            fleet_pick.",
        props: || {
            json!({
                "prompt": s("The task every agent gets"),
                "agents": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The agents, at most 16 attempts in all",
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": enum_s("Agent", &["claude", "codex", "gemini", "agy"]),
                            "count": int("How many of it (default 1)"),
                            "args": { "type": "array", "items": { "type": "string" }, "description": "Extra arguments, e.g. a model" },
                            "bin": s("Executable to run instead of the agent's default name (wrappers)"),
                        },
                        "required": ["kind"],
                        "additionalProperties": false,
                    },
                },
                "check": s("Shell command run in each worktree when its agent is done, e.g. \"cargo test\""),
                "check_timeout_s": int("Stop a check after this many seconds (default 1800)"),
                "timeout_s": int("Stop an agent after this many seconds (default: no limit)"),
                "max_parallel": int("Attempts that run at the same time (default: all)"),
                "name": s("Name of the fleet, its worktrees and branches (default: fleet, fleet-2, ...)"),
                "base": s("Commit or branch every attempt starts from (default: HEAD of the main checkout)"),
                "cwd": s("A directory in the repository (default: this agent's directory)"),
                "session": s("Session id or name for the panes"),
            })
        },
        required: &["prompt", "agents"],
    },
    Tool {
        name: "fleet_list",
        title: "List fleets",
        read_only: true,
        description: "The fleets (one task given to several agents) with the state of every \
            attempt.",
        props: || json!({ "all": boolean("Include fleets that were cleaned up") }),
        required: &[],
    },
    Tool {
        name: "fleet_show",
        title: "Show a fleet",
        read_only: true,
        description: "A fleet's attempts: state, elapsed time, pane, worktree, branch, and the \
            check's result with its last output. With wait: true, block until every attempt is \
            finished.",
        props: || {
            json!({
                "fleet": s("Fleet id (default: the newest)"),
                "wait": boolean("Wait until no attempt is queued, running or being checked"),
                "timeout_s": int("With wait: give up after this many seconds (default 600, max 3600)"),
            })
        },
        required: &[],
    },
    Tool {
        name: "fleet_compare",
        title: "Compare a fleet's attempts",
        read_only: true,
        description: "What every attempt of a fleet did, read from git now: commits, files and \
            lines changed, uncommitted files, the check's result, and which files several \
            attempts touched.",
        props: || json!({ "fleet": s("Fleet id (default: the newest)") }),
        required: &[],
    },
    Tool {
        name: "fleet_pick",
        title: "Take a fleet attempt's work",
        read_only: false,
        description: "Merge an attempt (merge: true), or only some files of it (files), into \
            the main checkout's branch. Refuses a main checkout with uncommitted changes. On a \
            conflict nothing is changed and the conflicting files are returned. With neither, \
            only marks the attempt as picked and returns its worktree. The other attempts stay \
            until fleet_clean.",
        props: || {
            json!({
                "fleet": s("Fleet id (default: the newest)"),
                "attempt": s("Attempt id (claude-1) or number"),
                "merge": boolean("Merge the whole attempt"),
                "files": { "type": "array", "items": { "type": "string" }, "description": "Merge only these files or directories" },
                "commit": s("Commit its uncommitted changes first with this message (\"\" for the default)"),
                "into": s("Target branch; the main checkout must be on it (default: its branch when the fleet started)"),
                "message": s("Message of the merge commit"),
            })
        },
        required: &["attempt"],
    },
    Tool {
        name: "fleet_stop",
        title: "Stop a fleet",
        read_only: false,
        description: "Stop attempts that are queued, running or being checked. Their worktrees \
            and what they did so far stay.",
        props: || {
            json!({
                "fleet": s("Fleet id (default: the newest)"),
                "attempts": { "type": "array", "items": { "type": "string" }, "description": "Only these attempts (default: all)" },
            })
        },
        required: &[],
    },
    Tool {
        name: "fleet_clean",
        title: "Clean up a fleet",
        read_only: false,
        description: "Remove the worktrees, branches and panes of a fleet's attempts. Attempts \
            that still run or have work that is not merged are kept and named with the reason, \
            unless force.",
        props: || {
            json!({
                "fleet": s("Fleet id (default: the newest)"),
                "attempts": { "type": "array", "items": { "type": "string" }, "description": "Only these attempts (default: all)" },
                "force": boolean("Also stop running attempts and remove work that is not merged"),
            })
        },
        required: &[],
    },
];

fn tools(read_only: bool) -> Vec<Value> {
    TOOLS
        .iter()
        .filter(|t| t.read_only || !read_only)
        .map(|t| {
            let mut schema = json!({
                "type": "object",
                "properties": (t.props)(),
                "additionalProperties": false,
            });
            if !t.required.is_empty() {
                schema["required"] = json!(t.required);
            }
            json!({
                "name": t.name,
                "title": t.title,
                "description": t.description.split_whitespace().collect::<Vec<_>>().join(" "),
                "inputSchema": schema,
                "annotations": {
                    "title": t.title,
                    "readOnlyHint": t.read_only,
                    "destructiveHint": matches!(
                        t.name,
                        "run"
                            | "send"
                            | "spawn_agent"
                            | "finish_agent"
                            | "plan_run"
                            | "plan_cancel"
                            | "fleet_run"
                            | "fleet_pick"
                            | "fleet_stop"
                            | "fleet_clean"
                    ),
                    "idempotentHint": t.read_only,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

fn tools_call(st: &Arc<State>, id: Value, params: Value, modern: bool) {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let send_err = |code, msg: String| st.out.send(&error_msg(&id, code, &msg, None));
    let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
        return send_err(INVALID_PARAMS, format!("Unknown tool: {name}"));
    };
    if st.read_only && !tool.read_only {
        return send_err(
            INVALID_PARAMS,
            format!("tool {name} is disabled (lb mcp --read-only)"),
        );
    }
    let args = match params.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(a) if a.is_object() => a.clone(),
        Some(_) => return send_err(INVALID_PARAMS, "arguments must be an object".into()),
    };
    if st.inflight.fetch_add(1, Ordering::SeqCst) >= MAX_INFLIGHT {
        st.inflight.fetch_sub(1, Ordering::SeqCst);
        return send_err(INTERNAL_ERROR, "too many tool calls in flight".into());
    }
    let st2 = st.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("mcp-{name}"))
        .spawn(move || {
            let ctx = Ctx { g: st2.g.clone() };
            let res = match call_tool(&ctx, tool.name, &args) {
                Ok(v) => v,
                Err(e) => tool_error(&e),
            };
            st2.inflight.fetch_sub(1, Ordering::SeqCst);
            if st2
                .cancelled
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id.to_string())
            {
                return;
            }
            let mut res = res;
            if modern && let Some(o) = res.as_object_mut() {
                o.insert("resultType".into(), json!("complete"));
                o.insert("_meta".into(), json!({ META_SERVER: server_info() }));
            }
            st2.out
                .send(&json!({ "jsonrpc": "2.0", "id": id, "result": res }));
        });
    if let Err(e) = spawned {
        st.inflight.fetch_sub(1, Ordering::SeqCst);
        st.out.send(&error_msg(
            &Value::Null,
            INTERNAL_ERROR,
            &format!("thread: {e}"),
            None,
        ));
    }
}

/// A tool execution error: reported in the result so the model can correct itself.
fn tool_error(e: &anyhow::Error) -> Value {
    let msg = match crate::advice::explain(e) {
        (text, Some(step)) => format!("{text}\n{step}"),
        (text, None) => text,
    };
    json!({ "content": [{ "type": "text", "text": msg }], "isError": true })
}

/// Structured result plus its JSON as text (for clients without structured content).
fn ok(v: Value) -> Result<Value> {
    Ok(json!({
        "content": [{ "type": "text", "text": v.to_string() }],
        "structuredContent": v,
        "isError": false,
    }))
}

fn arg_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn need_str<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    arg_str(a, k).ok_or_else(|| anyhow!("missing string argument `{k}`"))
}

/// The pane this agent runs in, for tools that default to it.
fn own_pane(a: &Value) -> Result<String> {
    arg_str(a, "target")
        .map(String::from)
        .or_else(|| {
            std::env::var("LADYBIRD_PANE")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            anyhow!(
                "no target: pass `target` (this MCP server is not running inside a Ladybird pane)"
            )
        })
}

fn clamp_timeout(a: &Value) -> f64 {
    a.get("timeout_s")
        .and_then(Value::as_f64)
        .filter(|t| *t > 0.0)
        .unwrap_or(600.0)
        .min(3600.0)
}

/// Keep the last `MAX_TEXT` bytes (at a char boundary).
fn tail_text(s: &str) -> (String, bool) {
    if s.len() <= MAX_TEXT {
        return (s.to_string(), false);
    }
    let mut cut = s.len() - MAX_TEXT;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    (s[cut..].to_string(), true)
}

fn call_tool(ctx: &Ctx, name: &str, a: &Value) -> Result<Value> {
    match name {
        "list_panes" => list_panes(ctx, a),
        "run" => run_tool(ctx, a),
        "wait" => {
            let target = need_str(a, "target")?;
            let states: Vec<String> = match a.get("states") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(v)) => {
                    let v: Option<Vec<String>> =
                        v.iter().map(|x| x.as_str().map(String::from)).collect();
                    let v = v.ok_or_else(|| anyhow!("states must be strings"))?;
                    if let Some(bad) = v.iter().find(|s| !STATES.contains(&s.as_str())) {
                        bail!("unknown state {bad:?}");
                    }
                    v
                }
                Some(_) => bail!("states must be an array"),
            };
            let timeout = clamp_timeout(a);
            let until = arg_str(a, "until");
            if let Some(u) = until
                && !["done", "exit", "idle", "prompt"].contains(&u)
            {
                bail!("until must be done, exit, idle or prompt, not {u:?}");
            }
            let fresh = a.get("fresh").and_then(Value::as_bool).unwrap_or(false);
            if !states.is_empty() && (until.is_some() || fresh) {
                bail!("pass states or until/fresh, not both");
            }
            if states.is_empty() {
                wait_until(ctx, target, until, fresh, timeout).and_then(ok)
            } else {
                wait_states(ctx, target, &states, timeout).and_then(ok)
            }
        }
        "search_history" => {
            let mut p = json!({
                "limit": a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 200),
            });
            for k in ["query", "cwd"] {
                if let Some(v) = a.get(k).and_then(Value::as_str) {
                    p[k] = json!(v);
                }
            }
            for k in ["regex", "output", "under", "failed", "unique"] {
                if let Some(v) = a.get(k).and_then(Value::as_bool) {
                    p[k] = json!(v);
                }
            }
            if let Some(e) = a.get("exit").and_then(Value::as_i64) {
                p["exit"] = json!(e);
            }
            let mut conn = ctx.connect()?;
            if let Some(w) = a.get("since").and_then(Value::as_str) {
                let now = crate::history::clock_there(&mut conn)?;
                p["since"] = json!(crate::history::parse_when(w, now)?);
            }
            let res = crate::text::clean_value(&conn.call("history.search", p)?);
            let entries = res["entries"].as_array().cloned().unwrap_or_default();
            let now = crate::history::clock_of(&res);
            let mut text = String::new();
            for e in &entries {
                text.push_str(&format!(
                    "#{} [{}] {} (exit {}, {}, {})\n",
                    e["id"],
                    crate::history::ago(e["start"].as_i64().unwrap_or(0), now),
                    e["command"].as_str().unwrap_or(""),
                    e["exit"],
                    e["cwd"].as_str().unwrap_or("?"),
                    e["pane"].as_str().unwrap_or("?"),
                ));
                for k in ["output_head", "output_tail"] {
                    if let Some(o) = e.get(k).and_then(Value::as_str).filter(|o| !o.is_empty()) {
                        text.push_str(o);
                        text.push('\n');
                    }
                }
            }
            if entries.is_empty() {
                text.push_str("no matching commands");
            }
            let (text, cut) = tail_text(&text);
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": { "entries": entries, "truncated": cut },
                "isError": false,
            }))
        }
        "search_scrollback" => {
            let p = json!({
                "pattern": need_str(a, "pattern")?,
                "case_sensitive": a.get("case_sensitive").and_then(Value::as_bool).unwrap_or(false),
                "literal": a.get("literal").and_then(Value::as_bool).unwrap_or(false),
                "limit": a.get("limit").and_then(Value::as_u64).unwrap_or(50).clamp(1, 500),
            });
            let res = crate::text::clean_value(&ctx.connect()?.call("search.scrollback", p)?);
            let mut text = String::new();
            for m in res["matches"].as_array().into_iter().flatten() {
                text.push_str(&format!(
                    "{}:{}: {}\n",
                    m["pane"].as_str().unwrap_or("?"),
                    m["line"],
                    m["text"].as_str().unwrap_or("")
                ));
            }
            if text.is_empty() {
                text.push_str("no matches");
            }
            let (text, cut) = tail_text(&text);
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": { "matches": res["matches"], "truncated": cut || res["truncated"] == true },
                "isError": false,
            }))
        }
        "capture" => {
            let mut p = json!({ "target": need_str(a, "target")? });
            let screen = a.get("screen").and_then(Value::as_bool).unwrap_or(false);
            match a.get("block") {
                None | Some(Value::Null) => {}
                Some(Value::String(b)) if b == "last" => {
                    insert_opt(&mut p, "block", Some(json!("last")))
                }
                Some(Value::String(b)) => insert_opt(
                    &mut p,
                    "block",
                    Some(json!(
                        b.parse::<u64>()
                            .map_err(|_| anyhow!("block must be \"last\" or an id"))?
                    )),
                ),
                Some(Value::Number(n)) => insert_opt(&mut p, "block", Some(json!(n))),
                Some(_) => bail!("block must be \"last\" or an id"),
            }
            let lines = a.get("lines").and_then(Value::as_u64);
            if p.get("block").is_none() && !screen {
                insert_opt(
                    &mut p,
                    "lines",
                    Some(json!(lines.unwrap_or(100).clamp(1, 100_000))),
                );
            } else if let Some(n) = lines {
                insert_opt(&mut p, "lines", Some(json!(n.clamp(1, 100_000))));
            }
            let res = ctx.connect()?.call("pane.capture", p)?;
            let (text, cut) = tail_text(res.get("text").and_then(Value::as_str).unwrap_or(""));
            Ok(json!({
                "content": [{ "type": "text", "text": text }],
                "structuredContent": { "text": text, "truncated": cut, "block": res.get("block") },
                "isError": false,
            }))
        }
        "send" => {
            let target = need_str(a, "target")?;
            let text = a
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("missing string argument `text`"))?;
            let mut bytes = if a.get("escapes").and_then(Value::as_bool).unwrap_or(false) {
                crate::text::unescape(text)
            } else {
                text.as_bytes().to_vec()
            };
            if a.get("enter").and_then(Value::as_bool).unwrap_or(false) {
                bytes.push(b'\r');
            }
            let n = bytes.len();
            crate::send_bytes(ctx, target, bytes)?;
            ok(json!({ "sent": n, "pane": target }))
        }
        "set_status" => {
            let state = need_str(a, "state")?;
            if !STATES.contains(&state) {
                bail!("state must be one of {}", STATES.join(", "));
            }
            let mut p = json!({ "target": own_pane(a)?, "state": state });
            insert_opt(&mut p, "reason", arg_str(a, "reason").map(|r| json!(r)));
            ctx.connect()?.call("status.set", p)?;
            ok(json!({ "ok": true }))
        }
        "notify" => {
            let mut p = json!({
                "title": need_str(a, "title")?,
                "body": a.get("body").and_then(Value::as_str).unwrap_or(""),
            });
            insert_opt(&mut p, "target", own_pane(a).ok().map(Value::String));
            ctx.connect()?.call("notify", p)?;
            ok(json!({ "ok": true }))
        }
        "fork_pane" => {
            let mut p = json!({ "target": own_pane(a)? });
            insert_opt(&mut p, "label", arg_str(a, "label").map(|x| json!(x)));
            insert_opt(
                &mut p,
                "direction",
                arg_str(a, "direction").map(|x| json!(x)),
            );
            if let Some(b) = arg_str(a, "block") {
                let v = if b == "last" {
                    json!("last")
                } else {
                    json!(
                        b.parse::<u64>()
                            .map_err(|_| anyhow!("block must be \"last\" or an id"))?
                    )
                };
                insert_opt(&mut p, "block", Some(v));
            }
            let res = ctx.connect()?.call("pane.fork", p)?;
            ok(json!({ "pane": brief_pane(res.get("pane").unwrap_or(&Value::Null)) }))
        }
        "session_tree" => {
            let mut p = json!({});
            insert_opt(&mut p, "session", arg_str(a, "session").map(|x| json!(x)));
            ok(ctx.connect()?.call("session.tree", p)?)
        }
        "attention" => {
            let flag = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
            let mut r = ctx.connect()?.call(
                "attention.list",
                json!({ "agents": flag("agents"), "needs": !flag("all") }),
            )?;
            // The whole screen of every waiting pane, for people who answer; `capture` reads one.
            for p in r["panes"].as_array_mut().into_iter().flatten() {
                p.as_object_mut().map(|p| p.remove("ask"));
            }
            ok(r)
        }
        "ack_attention" => {
            ctx.connect()?
                .call("attention.ack", json!({ "target": need_str(a, "target")? }))?;
            ok(json!({ "ok": true }))
        }
        "pending_prompts" => ok(json!({ "pending": crate::agent::pending(ctx)? })),
        "spawn_agent" => spawn_agent_tool(ctx, a),
        "finish_agent" => {
            use crate::worktree::{FinishOpts, Mode};
            let mode = match arg_str(a, "mode").unwrap_or("report") {
                "report" => Mode::Report,
                "merge" => Mode::Merge,
                "pr" => Mode::Pr,
                "discard" => Mode::Discard,
                m => bail!("mode must be report, merge, pr or discard, not {m:?}"),
            };
            let flag = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
            let opts = FinishOpts {
                mode,
                into: arg_str(a, "into").map(String::from),
                force: flag("force"),
                keep: flag("keep"),
                commit: a.get("commit").and_then(Value::as_str).map(String::from),
                remote: "origin".into(),
            };
            let (v, _) = crate::worktree::finish(ctx, need_str(a, "target")?, &opts)?;
            ok(v)
        }
        "plan_run" => {
            let id = match (arg_str(a, "plan"), arg_str(a, "path")) {
                (Some(_), Some(_)) => bail!("pass plan or path, not both"),
                (Some(text), None) => {
                    let base = match arg_str(a, "cwd") {
                        Some(d) => std::path::PathBuf::from(d),
                        None => std::env::current_dir()?,
                    };
                    crate::plan::start_detached(ctx, text, &base, "plan")?
                }
                (None, Some(path)) => {
                    let path = std::path::Path::new(path);
                    let text = crate::plan::read_limited(path)?;
                    let base = path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(std::path::Path::to_path_buf)
                        .unwrap_or(std::env::current_dir()?);
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "plan".into());
                    crate::plan::start_detached(ctx, &text, &base, &stem)?
                }
                (None, None) => bail!("pass plan (TOML text) or path"),
            };
            ok(json!({ "id": id, "state": "running" }))
        }
        "plan_status" => ok(crate::plan::status_json(ctx, arg_str(a, "id"))?),
        "plan_cancel" => ok(crate::plan::cancel_json(ctx, need_str(a, "id")?)?),
        "fleet_run" => fleet_run_tool(ctx, a),
        "fleet_list" => ok(ctx.connect()?.call(
            "fleet.list",
            json!({ "all": a.get("all").and_then(Value::as_bool).unwrap_or(false) }),
        )?),
        "fleet_show" => {
            let p = fleet_param(a);
            let mut c = ctx.connect()?;
            let v = if a.get("wait").and_then(Value::as_bool).unwrap_or(false) {
                let t = Duration::from_secs_f64(clamp_timeout(a));
                crate::fleet::wait_for(&mut c, p, Some(t))?
            } else {
                c.call("fleet.get", p)?
            };
            ok(v["fleet"].clone())
        }
        "fleet_compare" => {
            let v = ctx.connect()?.call("fleet.compare", fleet_param(a))?;
            ok(v["fleet"].clone())
        }
        "fleet_pick" => {
            let mut p = fleet_param(a);
            for k in ["attempt", "merge", "files", "commit", "into", "message"] {
                insert_opt(&mut p, k, a.get(k).filter(|v| !v.is_null()).cloned());
            }
            let v = ctx.connect()?.call("fleet.pick", p)?;
            let failed = crate::fleet::pick_code(&v) != 0;
            answer(v, failed)
        }
        "fleet_stop" => {
            let mut p = fleet_param(a);
            insert_opt(&mut p, "attempts", a.get("attempts").cloned());
            let v = ctx.connect()?.call("fleet.stop", p)?;
            let mut out = v["fleet"].clone();
            out["stopped"] = v["stopped"].clone();
            ok(out)
        }
        "fleet_clean" => {
            let mut p = fleet_param(a);
            for k in ["attempts", "force"] {
                insert_opt(&mut p, k, a.get(k).filter(|v| !v.is_null()).cloned());
            }
            let v = ctx.connect()?.call("fleet.clean", p)?;
            let mut out = v["fleet"].clone();
            out["removed"] = v["removed"].clone();
            out["kept"] = v["kept"].clone();
            answer(out, crate::fleet::clean_code(&v) != 0)
        }
        _ => bail!("unknown tool {name}"),
    }
}

/// `fleet`, when it was given.
fn fleet_param(a: &Value) -> Value {
    let mut p = json!({});
    insert_opt(&mut p, "fleet", arg_str(a, "fleet").map(|f| json!(f)));
    p
}

/// A structured result that may say that not everything asked for was done.
fn answer(v: Value, failed: bool) -> Result<Value> {
    let mut r = ok(v)?;
    r["isError"] = json!(failed);
    Ok(r)
}

fn fleet_run_tool(ctx: &Ctx, a: &Value) -> Result<Value> {
    let prompt = a.get("prompt").and_then(Value::as_str).unwrap_or("");
    crate::fleet::check_prompt(prompt)?;
    let list = a
        .get("agents")
        .and_then(Value::as_array)
        .filter(|l| !l.is_empty())
        .ok_or_else(|| anyhow!("agents must be a list of {{kind, count?, args?, bin?}}"))?;
    let mut wants = Vec::new();
    for w in list {
        let kind = crate::agent::parse_kind(need_str(w, "kind")?)
            .ok_or_else(|| anyhow!("kind must be claude, codex, gemini or agy"))?;
        let count = match w.get("count") {
            None | Some(Value::Null) => 1,
            Some(n) => n
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| (1..=crate::fleet::MAX_ATTEMPTS).contains(n))
                .ok_or_else(|| anyhow!("count must be 1 to {}", crate::fleet::MAX_ATTEMPTS))?,
        };
        let args = match w.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(v)) => v
                .iter()
                .map(|x| x.as_str().map(String::from))
                .collect::<Option<_>>()
                .ok_or_else(|| anyhow!("args must be strings"))?,
            Some(_) => bail!("args must be an array of strings"),
        };
        wants.push(crate::fleet::Want {
            kind,
            count,
            args,
            bin: arg_str(w, "bin").map(String::from),
        });
    }
    let cwd = match arg_str(a, "cwd") {
        Some(d) if ctx.remote().is_some() => d.to_string(),
        None if ctx.remote().is_some() => bail!("the server is on another machine: pass cwd"),
        d => crate::fleet::local_dir(d)?,
    };
    let mut p = json!({
        "prompt": prompt,
        "attempts": crate::fleet::attempts_json(&wants, prompt),
        "cwd": cwd,
    });
    for k in [
        "check",
        "check_timeout_s",
        "timeout_s",
        "max_parallel",
        "name",
        "base",
        "session",
    ] {
        insert_opt(&mut p, k, a.get(k).filter(|v| !v.is_null()).cloned());
    }
    insert_opt(
        &mut p,
        "worktree_root",
        crate::fleet::env_root().map(Value::String),
    );
    insert_opt(
        &mut p,
        "parent",
        crate::fleet::own_pane(ctx).map(Value::String),
    );
    let v = ctx.connect()?.call("fleet.run", p)?;
    ok(v["fleet"].clone())
}

fn spawn_agent_tool(ctx: &Ctx, a: &Value) -> Result<Value> {
    let kind_s = need_str(a, "kind")?;
    let kind = crate::agent::parse_kind(kind_s)
        .ok_or_else(|| anyhow!("kind must be claude, codex, gemini or agy"))?;
    let split = match arg_str(a, "split") {
        None => None,
        Some(x) => Some(
            <crate::SplitArg as clap::ValueEnum>::from_str(x, false)
                .map_err(|_| anyhow!("split must be right, left, below, above or tab"))?,
        ),
    };
    let worktree = match a.get("worktree") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(String::new()),
        Some(Value::String(n)) => Some(n.clone()),
        Some(_) => bail!("worktree must be true or a name"),
    };
    let args: Vec<String> = match a.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(v)) => v
            .iter()
            .map(|x| x.as_str().map(String::from))
            .collect::<Option<_>>()
            .ok_or_else(|| anyhow!("args must be strings"))?,
        Some(_) => bail!("args must be an array of strings"),
    };
    let sp = crate::agent::Spawn {
        kind,
        prompt: a.get("prompt").and_then(Value::as_str).map(String::from),
        label: arg_str(a, "label").map(String::from),
        split,
        target: arg_str(a, "target").map(String::from),
        cwd: arg_str(a, "cwd").map(String::from),
        session: arg_str(a, "session").map(String::from),
        bin: arg_str(a, "bin").map(String::from),
        no_lineage: false,
        worktree,
        worktree_root: None,
        base: arg_str(a, "base").map(String::from),
        args,
        env: Vec::new(),
    };
    let res = crate::agent::spawn_agent(ctx, &sp)?;
    let mut v = json!({ "pane": brief_pane(res.get("pane").unwrap_or(&Value::Null)) });
    if let Some(w) = res.get("worktree") {
        v["worktree"] = w.clone();
    }
    ok(v)
}

/// The fields of a pane an agent needs (state.get panes are verbose).
fn brief_pane(p: &Value) -> Value {
    let mut o = Map::new();
    for k in [
        "id",
        "label",
        "title",
        "cwd",
        "command",
        "agent",
        "exit_code",
        "git",
        "lineage",
    ] {
        if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
            o.insert(k.into(), v.clone());
        }
    }
    if let Some(s) = p.get("status") {
        o.insert(
            "status".into(),
            json!({ "state": s.get("state"), "reason": s.get("reason"), "since": s.get("since") }),
        );
    }
    Value::Object(o)
}

fn list_panes(ctx: &Ctx, a: &Value) -> Result<Value> {
    let nblocks = a.get("blocks").and_then(Value::as_u64).unwrap_or(1).min(10);
    let only = arg_str(a, "session");
    let mut conn = ctx.connect()?;
    let st = conn.call("state.get", json!({}))?;
    let me = std::env::var("LADYBIRD_PANE").ok();
    let empty = Vec::new();
    let mut out = Vec::new();
    for s in st
        .get("sessions")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
    {
        let sid = s.get("id").and_then(Value::as_str).unwrap_or("");
        let sname = s.get("name").and_then(Value::as_str).unwrap_or("");
        if only.is_some_and(|o| o != sid && o != sname) {
            continue;
        }
        for t in s.get("tabs").and_then(Value::as_array).unwrap_or(&empty) {
            let mut ids = Vec::new();
            leaves(t.get("layout").unwrap_or(&Value::Null), &mut ids);
            for id in ids {
                let Some(p) = st.pointer(&format!("/panes/{id}")) else {
                    continue;
                };
                let mut b = brief_pane(p);
                b["session"] = json!(sid);
                b["tab"] = t.get("id").cloned().unwrap_or(Value::Null);
                b["active"] = json!(t.get("active_pane").and_then(Value::as_str) == Some(&id));
                if me.as_deref() == Some(id.as_str()) {
                    b["self"] = json!(true);
                }
                if nblocks > 0
                    && let Ok(r) =
                        conn.call("pane.blocks", json!({ "target": id, "last": nblocks }))
                    && let Some(bl) = r.get("blocks").and_then(Value::as_array)
                    && !bl.is_empty()
                {
                    b["blocks"] = json!(bl);
                }
                out.push(b);
            }
        }
    }
    ok(json!({ "panes": out }))
}

fn leaves(n: &Value, out: &mut Vec<String>) {
    if let Some(p) = n.get("pane").and_then(Value::as_str) {
        out.push(p.to_string());
    } else if let Some(c) = n.get("children").and_then(Value::as_array) {
        for x in c {
            leaves(x, out);
        }
    }
}

fn run_tool(ctx: &Ctx, a: &Value) -> Result<Value> {
    let command = match (arg_str(a, "command"), a.get("argv")) {
        (Some(c), None | Some(Value::Null)) => json!(c),
        (None, Some(Value::Array(v))) if !v.is_empty() && v.iter().all(Value::is_string) => {
            json!(v)
        }
        (Some(_), Some(_)) => bail!("pass either command or argv, not both"),
        _ => {
            bail!("missing `command` (a shell command line) or `argv` (non-empty array of strings)")
        }
    };
    let mut p = json!({ "command": command });
    for k in ["label", "split", "target", "session"] {
        insert_opt(&mut p, k, arg_str(a, k).map(|x| json!(x)));
    }
    insert_opt(
        &mut p,
        "cwd",
        crate::local_cwd(ctx, arg_str(a, "cwd").map(String::from)).map(Value::String),
    );
    if let Some(env) = a.get("env").filter(|e| !e.is_null()) {
        let o = env
            .as_object()
            .filter(|o| o.values().all(Value::is_string))
            .ok_or_else(|| anyhow!("env must be an object of strings"))?;
        insert_opt(&mut p, "env", Some(Value::Object(o.clone())));
    }
    if let Ok(me) = std::env::var("LADYBIRD_PANE")
        && !me.is_empty()
        && ctx.remote().is_none()
    {
        insert_opt(&mut p, "lineage", Some(json!({ "parent": me })));
    }
    let mut conn = ctx.connect()?;
    let res = match conn.call("run", p.clone()) {
        // The caller's own pane may be gone or on another server: run without lineage.
        Err(e)
            if p.get("lineage").is_some()
                && e.downcast_ref::<ServerError>()
                    .is_some_and(|se| se.code == "not_found" && se.message.contains("pane")) =>
        {
            if let Some(o) = p.as_object_mut() {
                o.remove("lineage");
            }
            conn.call("run", p)?
        }
        r => r?,
    };
    let pane = brief_pane(res.get("pane").unwrap_or(&Value::Null));
    if !a.get("wait").and_then(Value::as_bool).unwrap_or(false) {
        return ok(json!({ "pane": pane }));
    }
    let id = pane
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("run returned no pane id"))?
        .to_string();
    let w = wait_exit(ctx, &id, clamp_timeout(a))?;
    let text = ctx
        .connect()?
        .call("pane.capture", json!({ "target": id, "lines": 200 }))
        .ok()
        .and_then(|r| r.get("text").and_then(Value::as_str).map(String::from))
        .unwrap_or_default();
    let (text, cut) = tail_text(text.trim_end());
    let mut v = json!({ "pane": pane, "output": text, "truncated": cut });
    if let Some(o) = v.as_object_mut()
        && let Some(w) = w.as_object()
    {
        for (k, x) in w {
            if k != "pane" {
                o.insert(k.clone(), x.clone());
            }
        }
    }
    ok(v)
}

/// Server-side `wait`; a timeout becomes a tool error that says what the pane is doing.
fn wait_exit(ctx: &Ctx, target: &str, timeout: f64) -> Result<Value> {
    wait_until(ctx, target, None, false, timeout)
}

/// Server-side `wait` (no polling), optionally with `until` / `fresh` (v0.6).
fn wait_until(
    ctx: &Ctx,
    target: &str,
    until: Option<&str>,
    fresh: bool,
    timeout: f64,
) -> Result<Value> {
    let mut conn = ctx.connect()?;
    let mut p = json!({ "target": target, "timeout_s": timeout });
    if let Some(u) = until {
        p["until"] = json!(u);
    }
    if fresh {
        p["fresh"] = json!(true);
    }
    match conn.call("wait", p) {
        Ok(r) => Ok(json!({
            "pane": target,
            "exit_code": r.get("exit_code"),
            "state": r.pointer("/status/state"),
            "reason": r.pointer("/status/reason"),
            "attention": r.get("attention"),
        })),
        Err(e)
            if e.downcast_ref::<ServerError>()
                .is_some_and(|se| se.code == "conflict" && se.message.contains("timeout")) =>
        {
            let state = pane_state(ctx, target)
                .ok()
                .flatten()
                .map(|(_, s, _)| s)
                .unwrap_or_else(|| "unknown".into());
            bail!("timed out after {timeout} s; {target} is still {state}")
        }
        Err(e) => Err(e),
    }
}

/// (id, state, reason) of a pane by id or label.
fn pane_state(ctx: &Ctx, target: &str) -> Result<Option<(String, String, Value)>> {
    let st = ctx.connect()?.call("state.get", json!({}))?;
    let Some(panes) = st.get("panes").and_then(Value::as_object) else {
        return Ok(None);
    };
    Ok(panes
        .values()
        .find(|p| {
            p.get("id").and_then(Value::as_str) == Some(target)
                || p.get("label").and_then(Value::as_str) == Some(target)
        })
        .map(|p| {
            (
                p.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                p.pointer("/status/state")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                p.pointer("/status/reason").cloned().unwrap_or(Value::Null),
            )
        }))
}

/// Poll the pane's status (cheap on the local socket) until it is in `states`.
fn wait_states(ctx: &Ctx, target: &str, states: &[String], timeout: f64) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    loop {
        let Some((id, state, reason)) = pane_state(ctx, target)? else {
            bail!("no such pane: {target}");
        };
        if states.contains(&state) {
            return Ok(json!({ "pane": id, "state": state, "reason": reason }));
        }
        if Instant::now() >= deadline {
            bail!("timed out after {timeout} s; {id} is still {state}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_list_is_well_formed() {
        let all = tools(false);
        assert_eq!(all.len(), TOOLS.len());
        let mut names = HashSet::new();
        for t in &all {
            let name = t["name"].as_str().unwrap();
            assert!(names.insert(name), "duplicate {name}");
            assert!(
                name.len() <= 128 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            );
            assert_eq!(t["inputSchema"]["type"], "object");
            assert!(!t["description"].as_str().unwrap().contains("  "));
            for r in t["inputSchema"]["required"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let r = r.as_str().unwrap();
                assert!(
                    t["inputSchema"]["properties"].get(r).is_some(),
                    "{name}: {r}"
                );
            }
        }
        let ro = tools(true);
        assert!(ro.iter().all(|t| t["annotations"]["readOnlyHint"] == true));
        let ro_names: Vec<&str> = ro.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            ro_names,
            [
                "list_panes",
                "wait",
                "capture",
                "session_tree",
                "attention",
                "pending_prompts",
                "plan_status",
                "search_history",
                "search_scrollback",
                "fleet_list",
                "fleet_show",
                "fleet_compare"
            ]
        );
    }

    #[test]
    fn versions() {
        assert!(supported().starts_with(&["2026-07-28"]));
        assert_eq!(
            modern_version(&json!({"_meta": {META_VERSION: "2026-07-28"}})),
            Some("2026-07-28")
        );
        assert_eq!(modern_version(&json!({})), None);
    }

    #[test]
    fn tail_keeps_char_boundaries() {
        let s = "가".repeat(MAX_TEXT); // 3 bytes each
        let (t, cut) = tail_text(&s);
        assert!(cut);
        assert!(t.len() <= MAX_TEXT && t.chars().all(|c| c == '가'));
        assert_eq!(tail_text("short"), ("short".into(), false));
    }

    #[test]
    fn brief_pane_drops_noise() {
        let p = json!({"id":"p1","label":null,"title":"zsh","pid":4,"cols":80,
            "status":{"state":"idle","reason":null,"since":3,"source":"heuristic"}});
        let b = brief_pane(&p);
        assert_eq!(
            b,
            json!({"id":"p1","title":"zsh","status":{"state":"idle","reason":null,"since":3}})
        );
    }
}
