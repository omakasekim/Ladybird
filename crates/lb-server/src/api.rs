//! Request dispatch: every method of the contract.

use crate::conn::{ConnQueue, Filter, Lines, Most, Open, Packed};
use crate::handover::gate::Pass;
use crate::layout::{self, Dir4};
use crate::server::{ApiErr, ApiResult, Model, NewPane, Server, new_tab, now_s, split_dir};
use crate::{procinfo, pty, upload};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lb_proto::model::{Direction, Session, StatusState};
use lb_proto::{Request, ServerInfo};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// (name, summary, params schema-ish)
pub const METHODS: &[(&str, &str, &str)] = &[
    ("api.list", "List every method with its parameters", "{}"),
    ("server.info", "Version, pid, host, home, uptime", "{}"),
    (
        "server.stop",
        "Save state and stop the server gracefully (panes are restored next start)",
        "{}",
    ),
    (
        "server.restart",
        "Let `program` (default: this server's own file) take over, without ending a single program; answers once it has (macOS, Linux)",
        r#"{"program?":"path of a ladybirdd, not older than this one"}"#,
    ),
    ("state.get", "All sessions, tabs, layouts and panes", "{}"),
    (
        "conn.binary",
        "Switch this connection to binary terminal frames; `deflate`: snapshots come compressed (`snapshot_z_b64`, binary kind 6); `lines`: they come with line numbers as binary kind 7, never in the text of an answer. Returns what is on",
        r#"{"deflate?":"bool (default false)","lines?":"bool (default false)"}"#,
    ),
    (
        "conn.flow",
        "Per-pane flow control: at most `window` unacked output bytes per pane (binary kind 5 acks); returns the window granted. `lines`: history wanted in a snapshot at most, and less is fine on a slow link",
        r#"{"window?":"number (bytes, 65536..16777216, default 2097152)","lines?":"number"}"#,
    ),
    (
        "session.create",
        "New session with one tab and one pane",
        r#"{"name?":"string","cwd?":"string","command?":"[string]|string"}"#,
    ),
    (
        "session.rename",
        "Rename a session",
        r#"{"session":"id|name","name":"string"}"#,
    ),
    (
        "session.kill",
        "Close a session and all its panes (`undo_s`: keep them that long for `close.undo`)",
        r#"{"session":"id|name","undo_s?":"number"}"#,
    ),
    (
        "tab.create",
        "New tab with one pane",
        r#"{"session?":"id|name","title?":"string","cwd?":"string","command?":"[string]|string"}"#,
    ),
    (
        "tab.rename",
        "Rename a tab",
        r#"{"tab":"id","title":"string"}"#,
    ),
    (
        "tab.close",
        "Close a tab and its panes (`undo_s`: keep them that long for `close.undo`)",
        r#"{"tab":"id","undo_s?":"number"}"#,
    ),
    ("tab.focus", "Make a tab active", r#"{"tab":"id"}"#),
    (
        "tab.move",
        "Reorder a tab within its session",
        r#"{"tab":"id","index":"int"}"#,
    ),
    (
        "pane.split",
        "Split a pane",
        r#"{"target":"pane id|label","direction":"right|left|below|above","cwd?":"string","command?":"[string]|string","label?":"string","ratio?":"float"}"#,
    ),
    (
        "pane.close",
        "Close a pane and kill its process (`undo_s`: keep it that long for `close.undo`)",
        r#"{"target":"pane","undo_s?":"number"}"#,
    ),
    (
        "pane.focus",
        "Focus a pane, or its neighbour in a direction",
        r#"{"target":"pane","direction?":"left|right|up|down"}"#,
    ),
    (
        "pane.swap",
        "Trade places with the neighbour in a direction; the splits keep their sizes",
        r#"{"target":"pane","direction":"left|right|up|down"}"#,
    ),
    (
        "pane.zoom",
        "Zoom a pane (toggle when `on` is absent)",
        r#"{"target":"pane","on?":"bool"}"#,
    ),
    (
        "pane.resize_split",
        "Move the nearest divider",
        r#"{"target":"pane","direction":"left|right|up|down","amount":"float"}"#,
    ),
    (
        "pane.set_ratios",
        "Set split ratios at a layout path",
        r#"{"tab":"id","path":"[int]","ratios":"[float]"}"#,
    ),
    (
        "pane.label",
        "Set or clear a pane label (unique)",
        r#"{"target":"pane","label":"string|null"}"#,
    ),
    (
        "pane.resize",
        "Set the pane's terminal size",
        r#"{"target":"pane","cols":"int","rows":"int","cell_w?":"int","cell_h?":"int"}"#,
    ),
    (
        "pane.input",
        "Send input to a pane",
        r#"{"target":"pane","data?":"string","data_b64?":"base64"}"#,
    ),
    (
        "pane.attach",
        "Receive a snapshot and then live output of a pane. `lines`: the most history in the snapshot. `bytes`: history that would make it larger is left out. With either and flow control, the snapshot is acked like output. After `conn.binary {lines: true}`: `held` says what the client still has of the pane, and `kept` in the answer which of that is the same here; the snapshot begins below it",
        r#"{"target":"pane","lines?":"number","bytes?":"number","held?":"{cols, end, lines, sums}"}"#,
    ),
    (
        "pane.lines",
        "Older lines of an attached pane, for a client with only some of them (after `conn.binary {lines: true}`). `place`: the oldest ones it has. They come as binary kind 7 before the answer; `line`: the number of the place here, null when it is gone",
        r#"{"target":"pane","place":"{cols, line, above, lines, sum}","lines":"number","bytes?":"number"}"#,
    ),
    (
        "pane.detach",
        "Stop receiving output of a pane",
        r#"{"target":"pane"}"#,
    ),
    (
        "pane.capture",
        "Plain text of a pane",
        r#"{"target":"pane","scrollback?":"bool","lines?":"int","block?":"\"last\"|int"}"#,
    ),
    (
        "pane.blocks",
        "Shell-integration command blocks (OSC 133)",
        r#"{"target":"pane","last?":"int"}"#,
    ),
    (
        "pane.clear",
        "Clear the server-side screen, scrollback and blocks (after a local clear)",
        r#"{"target":"pane"}"#,
    ),
    (
        "pane.restart",
        "Respawn the pane's command in place",
        r#"{"target":"pane"}"#,
    ),
    (
        "pane.fork",
        "New split in the same folder: an agent goes on in a copy of the conversation, anything else runs again; records lineage",
        r#"{"target":"pane","direction?":"right|left|below|above","label?":"string","block?":"\"last\"|int"}"#,
    ),
    (
        "run",
        "Run a command in a new tab or split",
        r#"{"command":"[string]|string","label?":"string","cwd?":"string","session?":"id|name","split?":"right|left|below|above|tab","target?":"pane to split (default: the active pane)","env?":"{string:string}","resume?":"[string]","agent?":"claude|codex|gemini|aider|other","lineage?":"{parent?, block?, label?, origin?, worktree?: {name, path, branch, repo, base?}}","focus?":"bool (default true): false leaves the active tab and pane as they are"}"#,
    ),
    (
        "wait",
        "Wait until a pane's process exits or its status is done/failed (until: exit, idle = not working, prompt = ready for input or asking you; fresh: only a command that ends after the last pane.input, or from now on)",
        r#"{"target":"pane","timeout_s?":"float","until?":"done|exit|idle|prompt","fresh?":"bool"}"#,
    ),
    (
        "attention.list",
        "Panes with their attention state (need, unread, bell, finished), status, last line and elapsed time; a pane that asks something has `ask` {id, lines, choices, text, enter, secret, cut?}",
        r#"{"agents?":"bool (only agent panes)","needs?":"bool (only panes that need you)"}"#,
    ),
    (
        "attention.ack",
        "Mark a pane seen: clears unread, bell and finished",
        r#"{"target":"pane"}"#,
    ),
    (
        "attention.answer",
        "Answer the question a pane waits with, if it still asks the same (`ask`: its id from attention.list)",
        r#"{"target":"pane","ask":"id","choice?":"key of a choice","text?":"one line, Enter is added","enter?":"true: the Enter key alone"}"#,
    ),
    (
        "status.set",
        "Set a pane's status manually",
        r#"{"target":"pane","state":"idle|working|waiting|done|failed","reason?":"string"}"#,
    ),
    (
        "notify",
        "Broadcast a notification",
        r#"{"target?":"pane","title":"string","body":"string"}"#,
    ),
    (
        "events.subscribe",
        "Receive events on this connection",
        r#"{"kinds?":"[string]","session?":"id"}"#,
    ),
    (
        "config.get",
        "Keymap, modes, actions, theme, font, settings",
        "{}",
    ),
    ("config.reload", "Re-read init.lua and settings.lua", "{}"),
    (
        "config.set",
        "Set one override in settings.lua (init.lua is never modified) and reload",
        r#"{"key":"string (dotted, e.g. font.size)","value":"any (null removes)"}"#,
    ),
    (
        "action.run",
        "Run an action (built-ins are handled by the GUI)",
        r#"{"name":"string","args?":"{}","context?":"{session?,tab?,pane?}"}"#,
    ),
    (
        "ui.respond",
        "Answer a ui.request",
        r#"{"request_id":"string","value":"any|null"}"#,
    ),
    (
        "clipboard.set",
        "Broadcast clipboard text",
        r#"{"text":"string"}"#,
    ),
    (
        "fs.upload",
        "Store a file under uploads/ (chunked with more/upload_id)",
        r#"{"name?":"string","data_b64":"base64","more?":"bool","upload_id?":"string"}"#,
    ),
    ("themes.list", "Built-in and user themes", "{}"),
    (
        "tcp.forward",
        "Open a TCP channel to a loopback port on the server (bytes flow as binary kind 4)",
        r#"{"channel":"u32 (client-chosen)","port":"u16","host?":"127.0.0.1|::1|localhost"}"#,
    ),
    (
        "tcp.close",
        "Close a tcp.forward channel",
        r#"{"channel":"u32"}"#,
    ),
    (
        "session.tree",
        "Fork tree of each session (pane lineage: parent, fork block, branch label)",
        r#"{"session?":"id|name"}"#,
    ),
    (
        "session.export",
        "One session as a self-contained document: layout, commands, cwd, labels, lineage, scrollback",
        r#"{"session?":"id|name","scrollback?":"bool (default true)"}"#,
    ),
    (
        "session.import",
        "Rebuild an exported session as a new session, or as further tabs of the session `into` (commands run only with run=true)",
        r#"{"doc":"session.export result","name?":"string","into?":"id|name","run?":"bool (default false)"}"#,
    ),
    (
        "presence.set",
        "Report this connection's display name, focused pane and cursor (event `presence`)",
        r#"{"name?":"string","focus?":"pane|null","cursor?":"[col,row]|null"}"#,
    ),
    (
        "presence.list",
        "Clients attached to panes, with names, roles and focus",
        "{}",
    ),
    (
        "share.create",
        "Mint a scoped share token (viewer with read_only, else controller); shown once",
        r#"{"session?":"id|name","pane?":"pane","read_only?":"bool","expires_s?":"int","label?":"string"}"#,
    ),
    (
        "share.list",
        "Share tokens (never the tokens themselves)",
        "{}",
    ),
    (
        "share.revoke",
        "Delete a share token and close its connections",
        r#"{"id":"share id or label"}"#,
    ),
    (
        "share.hosts",
        "Names of a reverse proxy the web client may be asked for by (empty: loopback only)",
        "{}",
    ),
    (
        "share.host_add",
        "Allow one exact https name of a reverse proxy in front of the loopback listener",
        r#"{"host":"name[:port]"}"#,
    ),
    (
        "share.host_remove",
        "Refuse that name again and close the connections that came in by it",
        r#"{"host":"name[:port]"}"#,
    ),
    (
        "pane.tap",
        "Receive `pane.input_tap` events with the input written to a pane (owner only)",
        r#"{"target":"pane","on?":"bool (default true)"}"#,
    ),
    (
        "pane.feed",
        "Write terminal output into a pane through the import sanitizer (replay)",
        r#"{"target":"pane","data?":"string","data_b64?":"base64","flush?":"bool"}"#,
    ),
    (
        "history.search",
        "Search the command history (OSC 133 blocks), newest first",
        r#"{"query?":"string (all terms, substring)","regex?":"bool","output?":"bool (also match output; include it)","cwd?":"string","under?":"bool (cwd prefix)","exit?":"int","failed?":"bool","host?":"string","pane?":"string","session?":"string","since?":"unix s","until?":"unix s","before_id?":"int","limit?":"int (100, max 10000)","unique?":"bool"}"#,
    ),
    (
        "history.get",
        "One history entry with its stored output",
        r#"{"id":"int"}"#,
    ),
    (
        "history.delete",
        "Delete history entries by id, or by filter (same filters as history.search)",
        r#"{"id?":"int","query?":"string","...":"filters"}"#,
    ),
    (
        "history.prune",
        "Apply retention (history.retention_days, history.max_mb) now",
        "{}",
    ),
    (
        "history.stats",
        "History store size, entry count, dropped records",
        "{}",
    ),
    (
        "ai.context",
        "One command block, secret-redacted, for a local model (refuses private panes)",
        r#"{"target?":"pane","block?":"\"last\"|\"last_failed\"|int","lines?":"int","question?":"string"}"#,
    ),
    (
        "history.private",
        "Mark a pane private: its commands' output is never stored (toggle when `on` is absent)",
        r#"{"target":"pane","on?":"bool"}"#,
    ),
    (
        "search.scrollback",
        "Regex search over the live scrollback of every pane (off the I/O loop)",
        r#"{"pattern":"regex","literal?":"bool","case_sensitive?":"bool","panes?":"[pane]","session?":"id|name","limit?":"int (200, max 10000)","per_pane?":"int (the newest hits of each pane, instead of limit)"}"#,
    ),
    (
        "pane.reveal",
        "Focus a pane and ask GUIs to scroll it to an absolute line (event pane.reveal)",
        r#"{"target":"pane","line":"int (absolute, from search.scrollback)"}"#,
    ),
];

pub const BUILTIN_ACTIONS: &[&str] = &[
    "split.right",
    "split.below",
    "split.left",
    "split.above",
    "pane.close",
    "pane.zoom",
    "pane.focus.left",
    "pane.focus.right",
    "pane.focus.up",
    "pane.focus.down",
    "pane.resize.left",
    "pane.resize.right",
    "pane.resize.up",
    "pane.resize.down",
    "tab.new",
    "tab.close",
    "tab.next",
    "tab.prev",
    "tab.goto",
    "session.new",
    "session.picker",
    "palette.open",
    "activity.toggle",
    "sidebar.toggle",
    "settings.open",
    "mode.enter",
    "mode.exit",
    "copy",
    "paste",
    "font.bigger",
    "font.smaller",
    "font.reset",
    "pane.fork",
    "pane.restart",
    "clear",
    "search.open",
    "block.prev",
    "block.next",
    "block.copy_output",
    "hints.open",
    "context.copy",
    "context.send",
    "history.open",
];

fn s<'a>(p: &'a Value, k: &str) -> ApiResult<&'a str> {
    p.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiErr::bad(format!("missing string param `{k}`")))
}
fn os(p: &Value, k: &str) -> Option<String> {
    p.get(k).and_then(Value::as_str).map(String::from)
}

/// `command` param: array of strings, or a shell string run with `$SHELL -lc`.
pub(crate) fn command_param(p: &Value, k: &str) -> ApiResult<Option<Vec<String>>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(c)) if c.trim().is_empty() => Err(ApiErr::bad("empty command")),
        // Plain words (`bash`, `htop -d 5`) run directly: faster, and an interactive shell named
        // this way still gets shell integration. Anything with shell syntax goes through $SHELL -lc.
        Some(Value::String(c))
            if !c.contains(|ch: char| "|&;<>()$`\\\"'*?[]#~=%{}!\n".contains(ch)) =>
        {
            Ok(Some(c.split_whitespace().map(String::from).collect()))
        }
        Some(Value::String(c)) => Ok(Some(vec![pty::default_shell(), "-lc".into(), c.clone()])),
        Some(Value::Array(a)) => {
            let v: Option<Vec<String>> = a.iter().map(|x| x.as_str().map(String::from)).collect();
            match v {
                Some(v) if !v.is_empty() => Ok(Some(v)),
                _ => Err(ApiErr::bad("command must be a non-empty array of strings")),
            }
        }
        _ => Err(ApiErr::bad("command must be a string or array")),
    }
}

fn env_param(p: &Value) -> Vec<(String, String)> {
    p.get("env")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn pane_json(srv: &Server, num: u32) -> Value {
    srv.model
        .lock()
        .panes
        .get(&num)
        .map(|p| json!(p))
        .unwrap_or(Value::Null)
}

/// Best current cwd of a pane: OSC 7 value, else the foreground process's cwd.
fn live_cwd(srv: &Server, num: u32) -> Option<String> {
    let rt = srv.pane_rt(num);
    let osc_or_meta = srv
        .model
        .lock()
        .panes
        .get(&num)
        .map(|p| (p.cwd.clone(), p.pid));
    let (meta_cwd, pid) = osc_or_meta?;
    let proc_cwd = rt
        .and_then(|r| r.foreground_pid())
        .and_then(procinfo::cwd_of)
        .or_else(|| pid.and_then(|p| procinfo::cwd_of(p as i32)));
    proc_cwd.or(Some(meta_cwd))
}

fn focus_in_model(m: &mut Model, pane_id: &str) -> bool {
    let Some((si, ti)) = m.locate(pane_id) else {
        return false;
    };
    let s = &mut m.sessions[si];
    let tid = s.tabs[ti].id.clone();
    s.tabs[ti].active_pane = Some(pane_id.to_string());
    s.active_tab = Some(tid);
    m.active_session = Some(s.id.clone());
    true
}

/// Handle one request from a connection; the response is queued on the connection.
/// `pass`: this request is under way, until that is dropped. Another server takes over only when no such
/// request is, or when it goes over too ([`Open`]).
pub async fn handle(srv: &Arc<Server>, conn: &Arc<ConnQueue>, req: Request, pass: Pass) {
    let id = req.id;
    pass.name(&req.method);
    match req.method.as_str() {
        "pane.attach" | "pane.lines" => {
            // It waits for the parser, and a long history takes a while to write and to compress.
            let (s, c) = (srv.clone(), conn.clone());
            let r = tokio::task::spawn_blocking(move || match req.method.as_str() {
                "pane.lines" => older(&s, &c, id, &req.params),
                _ => attach(&s, &c, id, &req.params),
            })
            .await;
            if let Err(e) = r.unwrap_or_else(|e| Err(ApiErr::internal(e.to_string()))) {
                respond(conn, id, Err(e));
            }
        }
        "wait" => match waiting(srv, &req.params) {
            Ok(w) => wait_later(srv, conn, id, w),
            Err(e) => respond(conn, id, Err(e)),
        },
        #[cfg(unix)]
        "server.restart" => {
            drop(pass);
            crate::handover::request(srv, conn, id, &req.params);
        }
        "action.run" | "lua.exec" => {
            let srv = srv.clone();
            let conn = conn.clone();
            tokio::spawn(async move {
                let _pass = pass;
                let before = srv.journal.changes();
                let r = call(&srv, Some(&conn), &req.method, req.params).await;
                respond_durable(&srv, &conn, id, r, before, &req.method);
            });
        }
        _ => {
            let before = srv.journal.changes();
            let r = call(srv, Some(conn), &req.method, req.params).await;
            respond_durable(srv, conn, id, r, before, &req.method);
        }
    }
}

/// Answer a `wait` when it is over, without keeping the next requests waiting.
pub(crate) fn wait_later(srv: &Arc<Server>, conn: &Arc<ConnQueue>, id: u64, w: Waiting) {
    conn.open.lock().insert(id, Open::Wait(w.clone()));
    let (srv, conn) = (srv.clone(), conn.clone());
    tokio::spawn(async move {
        let r = waited(&srv, w).await;
        // Not while another server takes over: it waits on, and answers.
        let _pass = srv.gate.enter("the end of a wait").await;
        conn.open.lock().remove(&id);
        srv.journal.reply(&conn, 0, answer(id, r).into());
    });
}

/// `pane.input` with `data_b64`, streamed (see net.rs fast path).
pub async fn input_b64(srv: &Arc<Server>, target: &str, b64: &str) -> ApiResult<Value> {
    let num = srv.resolve(target)?;
    let rt = srv.terminal(num)?;
    crate::attention::on_input_b64(srv, &rt, b64);
    srv.shares.tap_b64(num, b64);
    match rt.write_input_b64(b64).await {
        Ok(n) => Ok(json!({ "written": n })),
        Err("bad base64") => Err(ApiErr::bad("bad base64")),
        Err(e) => Err(ApiErr::conflict(e)),
    }
}

/// Reply once the model changes made while handling the request are in the journal (durability
/// layer, journal.rs): an acknowledged mutation survives `kill -9`.
fn respond_durable(
    srv: &Arc<Server>,
    conn: &Arc<ConnQueue>,
    id: u64,
    r: ApiResult<Value>,
    before: u64,
    method: &str,
) {
    let after = srv.journal.changes();
    let seq = if after > before && !crate::journal::read_only(method) {
        after
    } else {
        0
    };
    srv.journal.reply(conn, seq, answer(id, r).into());
}

pub fn respond(conn: &ConnQueue, id: u64, r: ApiResult<Value>) {
    conn.push_json(answer(id, r).into());
}

/// One that is larger than a frame becomes an error: a client that gets such a frame gives up the
/// connection.
fn answer(id: u64, r: ApiResult<Value>) -> String {
    let text = match r {
        Ok(v) => json!({ "id": id, "result": v }),
        Err(e) => json!({ "id": id, "error": e.to_rpc() }),
    }
    .to_string();
    if text.len() <= lb_proto::frame::MAX_FRAME {
        return text;
    }
    let mib = |n: usize| n.div_ceil(1 << 20);
    let e = ApiErr::bad(format!(
        "the answer has {} MiB, and {} are the most: ask for less, for example with `lines`",
        mib(text.len()),
        mib(lb_proto::frame::MAX_FRAME)
    ));
    json!({ "id": id, "error": e.to_rpc() }).to_string()
}

/// An optional number; anything else in its place is an error.
fn number(p: &Value, k: &str) -> ApiResult<Option<u64>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) => Ok(Some(n)),
            None => Err(ApiErr::bad(format!("`{k}` must be a number"))),
        },
    }
}

/// Something the client describes in a parameter.
fn described<T: serde::de::DeserializeOwned>(p: &Value, k: &str) -> ApiResult<Option<T>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| ApiErr::bad(format!("`{k}`: {e}"))),
    }
}

/// The newest command blocks (OSC 133) that reach line `first`, the newest one first.
fn blocks_from(term: &lb_term::Terminal, first: i64) -> Vec<&lb_term::Block> {
    let newest = term.blocks_iter().rev().take(500);
    newest
        .take_while(|b| b.output_end.is_none_or(|end| end >= first))
        .collect()
}

/// Attach: snapshot + subscribe atomically under the pane lock, and queue the response there
/// too, so no output can arrive before it.
fn attach(srv: &Arc<Server>, conn: &Arc<ConnQueue>, id: u64, p: &Value) -> ApiResult<()> {
    let num = srv.resolve(s(p, "target")?)?;
    let rt = srv.terminal(num)?;
    let (lines, bytes) = (number(p, "lines")?, number(p, "bytes")?);
    let most = |n: Option<u64>| n.map_or(usize::MAX, |n| n as usize);
    let most = (lines.is_some() || bytes.is_some()).then(|| Most {
        lines: most(lines),
        bytes: most(bytes),
    });
    let pane = pane_json(srv, num);
    if conn.numbered.load(Ordering::Relaxed) {
        let held = described(p, "held")?;
        rt.attach(conn, most, held.as_ref(), |lines, kept, term| {
            let size = lines.data.size();
            let mut r = json!({
                "pane": pane,
                "first_line": lines.first,
                "oldest_line": lines.oldest,
                "blocks": blocks_from(term, lines.first),
                "cell_px": [term.cell_pixels().0, term.cell_pixels().1],
            });
            if let Some(k) = kept {
                r["kept"] = json!(k);
            }
            pty::Answer {
                lines: Some(Lines {
                    pane: num,
                    re: id,
                    lines,
                    older: false,
                }),
                text: json!({ "id": id, "result": r }).to_string(),
                size,
            }
        });
        srv.shares.presence_dirty.notify_one();
        return Ok(());
    }
    rt.attach(conn, most, None, |snapshot, _, term| {
        // Command blocks ride along (the snapshot has no OSC 133 marks), with the lines that
        // let the client move them into its own line space.
        let blocks: Vec<&lb_term::Block> = term.blocks_iter().rev().take(500).collect();
        let (key, data) = match snapshot.data {
            Packed::Deflated(z) => ("snapshot_z_b64", B64.encode(z)),
            Packed::Plain(s) => ("snapshot_b64", B64.encode(s)),
        };
        let size = data.len();
        let msg = json!({ "id": id, "result": {
            "pane": pane,
            key: data,
            "blocks": blocks,
            "blocks_first_line": term.first_abs_line(),
            "blocks_bottom_line": term.viewport_to_abs(usize::from(term.rows()).saturating_sub(1)),
            // The cell size images are measured in (docs/graphics.md "Sizing"); the web
            // client places kitty images with it.
            "cell_px": [term.cell_pixels().0, term.cell_pixels().1],
        } });
        pty::Answer {
            lines: None,
            text: msg.to_string(),
            size,
        }
    });
    srv.shares.presence_dirty.notify_one();
    Ok(())
}

/// Older lines for a client that has some of a pane's (`pane.lines`).
fn older(srv: &Arc<Server>, conn: &Arc<ConnQueue>, id: u64, p: &Value) -> ApiResult<()> {
    if !conn.numbered.load(Ordering::Relaxed) {
        return Err(ApiErr::conflict("needs `conn.binary` with `lines`"));
    }
    let num = srv.resolve(s(p, "target")?)?;
    let rt = srv.terminal(num)?;
    let place = described(p, "place")?.ok_or_else(|| ApiErr::bad("missing `place`"))?;
    let lines = number(p, "lines")?.ok_or_else(|| ApiErr::bad("missing `lines`"))?;
    let most = Most {
        lines: lines as usize,
        bytes: number(p, "bytes")?.map_or(usize::MAX, |n| n as usize),
    };
    rt.older(conn, &place, most, |at, part, term| {
        let first = part.as_ref().map(|p| p.first).or(at);
        let ended = |b: &&lb_term::Block| match (first, at) {
            (Some(first), Some(at)) => {
                b.prompt_line < at && b.output_end.is_some_and(|end| end >= first)
            }
            _ => false,
        };
        let blocks: Vec<&lb_term::Block> = term.blocks_iter().filter(ended).collect();
        let r = json!({
            "line": at,
            "first_line": first,
            "oldest_line": term.first_stored_line(),
            "cols": term.cols(),
            "blocks": blocks,
        });
        if let Some(lines) = part {
            conn.push_lines(Lines {
                pane: num,
                re: id,
                lines,
                older: true,
            });
        }
        respond(conn, id, Ok(r));
    });
    Ok(())
}

pub async fn call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "api.list" | "server.info" | "server.stop" | "server.restart" | "state.get"
        | "conn.binary" | "conn.flow" => server_call(srv, conn, method, p).await,
        "session.create" | "session.rename" | "session.kill" | "tab.create" | "tab.rename"
        | "tab.close" | "tab.focus" | "tab.move" | "session.tree" | "session.export"
        | "session.import" => session_call(srv, conn, method, p).await,
        "pane.split" | "pane.close" | "pane.focus" | "pane.zoom" | "pane.resize_split"
        | "pane.set_ratios" | "pane.label" | "pane.resize" | "pane.reveal" | "pane.swap" => {
            pane_layout_call(srv, conn, method, p).await
        }
        "pane.input" | "pane.detach" | "pane.capture" | "pane.blocks" | "pane.clear"
        | "pane.restart" | "pane.fork" => pane_io_call(srv, conn, method, p).await,
        "run" | "wait" | "status.set" | "notify" | "events.subscribe" => {
            job_call(srv, conn, method, p).await
        }
        "attention.answer" => crate::ask::answer(srv, &p).await,
        "attention.list" | "attention.ack" => crate::attention::call(srv, method, &p),
        "config.get" | "config.reload" | "config.set" | "action.run" | "lua.exec"
        | "config.error" | "ui.respond" | "clipboard.set" | "themes.list" => {
            config_call(srv, conn, method, p).await
        }
        "fs.upload" | "history.search" | "history.get" | "history.delete" | "history.prune"
        | "history.stats" | "ai.context" | "history.private" | "search.scrollback" => {
            data_call(srv, conn, method, p).await
        }
        "presence.set" | "presence.list" | "share.create" | "share.list" | "share.revoke"
        | "share.hosts" | "share.host_add" | "share.host_remove" | "pane.tap" | "pane.feed" => {
            crate::share::call(srv, conn, method, &p).await
        }
        m if m.starts_with("push.") => crate::push::call(srv, conn, m, &p).await,
        "close.undo" => crate::closed::call(srv, method, &p),
        m if m.starts_with("layout.") && crate::workspace::METHODS.iter().any(|x| x.0 == m) => {
            let (srv, m) = (srv.clone(), m.to_string());
            tokio::task::spawn_blocking(move || crate::workspace::call(&srv, &m, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        m if m.starts_with("fleet.") => {
            // git and the disk: never on an I/O thread.
            let (srv, m) = (srv.clone(), m.to_string());
            tokio::task::spawn_blocking(move || crate::fleet::call(&srv, &m, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        _ => Err(unknown_method(method)),
    }
}

/// Server, connection and API introspection methods.
async fn server_call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "api.list" => Ok(
            json!({ "methods": METHODS.iter().chain(crate::workspace::METHODS).chain(crate::closed::METHODS).chain(crate::fleet::METHODS).chain(crate::push::METHODS).map(|(n, s, params)| json!({
            "name": n, "summary": s, "params": serde_json::from_str::<Value>(params).unwrap_or(Value::Null)
        })).collect::<Vec<_>>() }),
        ),
        "server.info" => Ok(json!(ServerInfo {
            version: lb_proto::VERSION.into(),
            pid: std::process::id(),
            hostname: srv.hostname.clone(),
            home: srv.home.to_string_lossy().into_owned(),
            started_at: srv.started_at,
            uptime_s: srv.uptime_s(),
            save_error: srv.save.error(),
            hands_over: crate::handover::POSSIBLE,
            last_restart: srv.last_restart.get().cloned(),
        })),
        "server.stop" => {
            srv.shutdown.notify_one();
            Ok(json!({}))
        }
        // `handle` does it. What comes here is a script, which would wait for itself, or another system.
        "server.restart" => Err(ApiErr::bad(if crate::handover::POSSIBLE {
            "a script cannot do this: run `lb server restart`"
        } else {
            "not on this system: stop the server, and the next `lb` starts the new one"
        })),
        "state.get" => {
            srv.redate();
            let mut v = json!(srv.model.lock().snapshot());
            // Another computer's clock may differ: ages are against this one.
            v["now"] = json!(crate::server::now_s());
            Ok(v)
        }
        "conn.binary" => {
            let c = conn.ok_or_else(|| ApiErr::bad("needs a connection"))?;
            c.binary.store(true, Ordering::Relaxed);
            for (key, on) in [("deflate", &c.deflate), ("lines", &c.numbered)] {
                if let Some(v) = p.get(key).and_then(Value::as_bool) {
                    on.store(v, Ordering::Relaxed);
                }
            }
            Ok(json!({
                "deflate": c.deflate.load(Ordering::Relaxed),
                "lines": c.numbered.load(Ordering::Relaxed),
            }))
        }
        "conn.flow" => {
            let c = conn.ok_or_else(|| ApiErr::bad("needs a connection"))?;
            let window = number(&p, "window")?;
            let lines = number(&p, "lines")?.map(|n| n as usize);
            Ok(json!({ "window": c.set_flow(window, lines) }))
        }
        _ => Err(unknown_method(method)),
    }
}

/// Sessions and tabs: create, rename, close, focus, reorder, tree, export/import.
async fn session_call(
    srv: &Arc<Server>,
    _conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "session.create" => {
            let spec = NewPane {
                cwd: os(&p, "cwd"),
                command: command_param(&p, "command")?,
                ..Default::default()
            };
            let (sid, num) = {
                let mut m = srv.model.lock();
                let num = m.alloc_pane();
                srv.meta_pane(&mut m, &spec, num)?;
                let sid = m.alloc_session();
                let tab = new_tab(&mut m, None, &format!("p{num}"));
                let name = os(&p, "name")
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| sid.clone());
                m.sessions.push(Session {
                    id: sid.clone(),
                    name,
                    active_tab: Some(tab.id.clone()),
                    tabs: vec![tab],
                    created_at: now_s(),
                });
                m.active_session = Some(sid.clone());
                (sid, num)
            };
            let pane = srv.start_pane(num, env_param(&p), None)?;
            let m = srv.model.lock();
            let session = m.sessions.iter().find(|x| x.id == sid).cloned();
            Ok(json!({ "session": session, "pane": pane }))
        }
        "session.rename" => {
            let name = s(&p, "name")?.to_string();
            let mut m = srv.model.lock();
            let i = m
                .find_session(s(&p, "session")?)
                .ok_or_else(|| ApiErr::not_found("no such session"))?;
            m.sessions[i].name = name;
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "session.kill" => {
            let nums = {
                let m = srv.model.lock();
                let i = m
                    .find_session(s(&p, "session")?)
                    .ok_or_else(|| ApiErr::not_found("no such session"))?;
                session_panes(&m.sessions[i])
            };
            Ok(crate::closed::close(
                srv,
                &nums,
                crate::closed::undo_param(&p)?,
            ))
        }
        "tab.create" => {
            let spec0 = NewPane {
                cwd: os(&p, "cwd"),
                command: command_param(&p, "command")?,
                ..Default::default()
            };
            let (tid, num) = {
                let mut m = srv.model.lock();
                let si = match os(&p, "session") {
                    Some(sn) => m
                        .find_session(&sn)
                        .ok_or_else(|| ApiErr::not_found("no such session"))?,
                    None => m
                        .active_session_index()
                        .ok_or_else(|| ApiErr::not_found("no session"))?,
                };
                let num = m.alloc_pane();
                srv.meta_pane(&mut m, &spec0, num)?;
                let tab = new_tab(&mut m, os(&p, "title"), &format!("p{num}"));
                let tid = tab.id.clone();
                let sess = &mut m.sessions[si];
                sess.tabs.push(tab);
                sess.active_tab = Some(tid.clone());
                let sid = sess.id.clone();
                m.active_session = Some(sid);
                (tid, num)
            };
            let pane = srv.start_pane(num, env_param(&p), None)?;
            let m = srv.model.lock();
            let tab = m
                .find_tab(&tid)
                .map(|(si, ti)| m.sessions[si].tabs[ti].clone());
            Ok(json!({ "tab": tab, "pane": pane }))
        }
        "tab.rename" => {
            let title = s(&p, "title")?.to_string();
            let mut m = srv.model.lock();
            let (si, ti) = m
                .find_tab(s(&p, "tab")?)
                .ok_or_else(|| ApiErr::not_found("no such tab"))?;
            m.sessions[si].tabs[ti].title = title;
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "tab.close" => {
            let nums = {
                let m = srv.model.lock();
                let (si, ti) = m
                    .find_tab(s(&p, "tab")?)
                    .ok_or_else(|| ApiErr::not_found("no such tab"))?;
                let mut v = Vec::new();
                layout::leaves(&m.sessions[si].tabs[ti].layout, &mut v);
                v.iter()
                    .filter_map(|x| lb_proto::model::pane_number(x))
                    .collect::<Vec<_>>()
            };
            Ok(crate::closed::close(
                srv,
                &nums,
                crate::closed::undo_param(&p)?,
            ))
        }
        "tab.focus" => {
            let mut m = srv.model.lock();
            let (si, ti) = m
                .find_tab(s(&p, "tab")?)
                .ok_or_else(|| ApiErr::not_found("no such tab"))?;
            let tid = m.sessions[si].tabs[ti].id.clone();
            m.sessions[si].active_tab = Some(tid);
            m.active_session = Some(m.sessions[si].id.clone());
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "tab.move" => {
            let index = p
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiErr::bad("missing `index`"))? as usize;
            let mut m = srv.model.lock();
            let (si, ti) = m
                .find_tab(s(&p, "tab")?)
                .ok_or_else(|| ApiErr::not_found("no such tab"))?;
            let tabs = &mut m.sessions[si].tabs;
            let t = tabs.remove(ti);
            let at = index.min(tabs.len());
            tabs.insert(at, t);
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "session.tree" => crate::tree::tree(&srv.model.lock(), os(&p, "session").as_deref()),
        "session.export" => {
            let srv = srv.clone();
            tokio::task::spawn_blocking(move || crate::tree::export(&srv, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        "session.import" => {
            let srv = srv.clone();
            tokio::task::spawn_blocking(move || crate::tree::import(&srv, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        _ => Err(unknown_method(method)),
    }
}

/// Pane placement: split, close, focus, zoom, sizes and labels.
async fn pane_layout_call(
    srv: &Arc<Server>,
    _conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "pane.split" => {
            let target = srv.resolve(s(&p, "target")?)?;
            let dir = split_dir(s(&p, "direction")?)
                .ok_or_else(|| ApiErr::bad("direction must be right|left|below|above"))?;
            let ratio = p.get("ratio").and_then(Value::as_f64).unwrap_or(0.5) as f32;
            let cwd = os(&p, "cwd").or_else(|| live_cwd(srv, target));
            let spec = NewPane {
                cwd,
                command: command_param(&p, "command")?,
                label: os(&p, "label"),
                ..Default::default()
            };
            let num = split_model(srv, target, dir, ratio, &spec)?;
            let pane = srv.start_pane(num, env_param(&p), None)?;
            Ok(json!({ "pane": pane }))
        }
        "pane.close" => {
            let num = srv.resolve(s(&p, "target")?)?;
            Ok(crate::closed::close(
                srv,
                &[num],
                crate::closed::undo_param(&p)?,
            ))
        }
        "pane.focus" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let mut m = srv.model.lock();
            let mut id = format!("p{num}");
            if let Some(d) = os(&p, "direction") {
                let d = Dir4::parse(&d)
                    .ok_or_else(|| ApiErr::bad("direction must be left|right|up|down"))?;
                let (si, ti) = m
                    .locate(&id)
                    .ok_or_else(|| ApiErr::not_found("pane not in a layout"))?;
                match layout::neighbor(&m.sessions[si].tabs[ti].layout, &id, d) {
                    Some(n) => id = n,
                    None => return Ok(json!({ "pane": id, "moved": false })),
                }
            }
            focus_in_model(&mut m, &id);
            drop(m);
            srv.changed();
            Ok(json!({ "pane": id, "moved": true }))
        }
        "pane.swap" => {
            let id = format!("p{}", srv.resolve(s(&p, "target")?)?);
            let d = Dir4::parse(s(&p, "direction")?)
                .ok_or_else(|| ApiErr::bad("direction must be left|right|up|down"))?;
            let mut m = srv.model.lock();
            let (si, ti) = m
                .locate(&id)
                .ok_or_else(|| ApiErr::not_found("pane not in a layout"))?;
            let tab = &mut m.sessions[si].tabs[ti];
            let Some(other) = layout::neighbor(&tab.layout, &id, d) else {
                return Ok(json!({ "moved": false }));
            };
            layout::swap(&mut tab.layout, &id, &other);
            drop(m);
            srv.changed();
            Ok(json!({ "moved": true, "with": other }))
        }
        "pane.zoom" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let id = format!("p{num}");
            let mut m = srv.model.lock();
            let (si, ti) = m
                .locate(&id)
                .ok_or_else(|| ApiErr::not_found("pane not in a layout"))?;
            let tab = &mut m.sessions[si].tabs[ti];
            let on = p
                .get("on")
                .and_then(Value::as_bool)
                .unwrap_or(tab.zoomed.as_deref() != Some(id.as_str()));
            tab.zoomed = on.then(|| id.clone());
            if on {
                tab.active_pane = Some(id);
            }
            drop(m);
            srv.changed();
            Ok(json!({ "zoomed": on }))
        }
        "pane.resize_split" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let d = Dir4::parse(s(&p, "direction")?)
                .ok_or_else(|| ApiErr::bad("direction must be left|right|up|down"))?;
            let amount = p.get("amount").and_then(Value::as_f64).unwrap_or(0.05) as f32;
            let id = format!("p{num}");
            let mut m = srv.model.lock();
            let (si, ti) = m
                .locate(&id)
                .ok_or_else(|| ApiErr::not_found("pane not in a layout"))?;
            let ok = layout::resize(&mut m.sessions[si].tabs[ti].layout, &id, d, amount);
            drop(m);
            if ok {
                srv.changed();
            }
            Ok(json!({ "resized": ok }))
        }
        "pane.set_ratios" => {
            let path: Vec<usize> = p
                .get("path")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_u64)
                        .map(|x| x as usize)
                        .collect()
                })
                .unwrap_or_default();
            let ratios: Vec<f32> = p
                .get("ratios")
                .and_then(Value::as_array)
                .ok_or_else(|| ApiErr::bad("missing `ratios`"))?
                .iter()
                .map(|x| x.as_f64().unwrap_or(-1.0) as f32)
                .collect();
            let mut m = srv.model.lock();
            let (si, ti) = m
                .find_tab(s(&p, "tab")?)
                .ok_or_else(|| ApiErr::not_found("no such tab"))?;
            layout::set_ratios(&mut m.sessions[si].tabs[ti].layout, &path, &ratios)
                .map_err(ApiErr::bad)?;
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "pane.label" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let label = os(&p, "label").filter(|l| !l.is_empty());
            let mut m = srv.model.lock();
            if let Some(l) = &label {
                if lb_proto::model::pane_number(l).is_some() {
                    return Err(ApiErr::bad("a label may not look like a pane id"));
                }
                if m.panes
                    .iter()
                    .any(|(n, x)| *n != num && x.label.as_deref() == Some(l.as_str()))
                {
                    return Err(ApiErr::conflict(format!("label {l} is taken")));
                }
            }
            if let Some(x) = m.panes.get_mut(&num) {
                x.label = label;
            }
            drop(m);
            srv.changed();
            Ok(json!({}))
        }
        "pane.resize" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let cols = p
                .get("cols")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiErr::bad("missing `cols`"))?
                .clamp(2, 1000) as u16;
            let rows = p
                .get("rows")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiErr::bad("missing `rows`"))?
                .clamp(1, 500) as u16;
            // Optional real cell size in pixels (GUI font metrics); both or neither.
            let cell = match (
                p.get("cell_w").and_then(Value::as_u64),
                p.get("cell_h").and_then(Value::as_u64),
            ) {
                (Some(w), Some(h)) => Some((w.clamp(1, 1024) as u16, h.clamp(1, 1024) as u16)),
                _ => None,
            };
            let changed = {
                let mut m = srv.model.lock();
                match m.panes.get_mut(&num) {
                    Some(x) if x.cols != cols || x.rows != rows => {
                        x.cols = cols;
                        x.rows = rows;
                        true
                    }
                    _ => false,
                }
            };
            let rt = srv.pane_rt(num);
            let cell_changed = match (&rt, cell) {
                (Some(rt), Some((w, h))) => rt.set_cell_px(w, h),
                _ => false,
            };
            if (changed || cell_changed)
                && let Some(rt) = &rt
            {
                rt.resize(cols, rows);
            }
            if changed {
                srv.changed();
            }
            Ok(json!({}))
        }
        "pane.reveal" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let line = p
                .get("line")
                .and_then(Value::as_i64)
                .ok_or_else(|| ApiErr::bad("missing int param `line`"))?;
            let id = format!("p{num}");
            {
                let mut m = srv.model.lock();
                focus_in_model(&mut m, &id);
            }
            srv.changed();
            srv.emit("pane.reveal", json!({ "pane": id, "line": line }));
            Ok(json!({ "pane": id, "line": line }))
        }
        _ => Err(unknown_method(method)),
    }
}

/// Pane contents and processes: input, capture, blocks, clear, restart, fork.
async fn pane_io_call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "pane.input" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let data: Vec<u8> = match (
                p.get("data").and_then(Value::as_str),
                p.get("data_b64").and_then(Value::as_str),
            ) {
                (Some(d), _) => d.as_bytes().to_vec(),
                (None, Some(b)) => B64.decode(b).map_err(|_| ApiErr::bad("bad base64"))?,
                _ => return Err(ApiErr::bad("missing `data` or `data_b64`")),
            };
            let rt = srv.terminal(num)?;
            crate::attention::on_input(srv, &rt, &data);
            srv.may_choose(&rt, &data);
            srv.shares.tap(num, &data);
            rt.note_sent();
            if !rt.write_input(&data).await {
                return Err(ApiErr::conflict("pane process is not running"));
            }
            Ok(json!({ "written": data.len() }))
        }
        "pane.detach" => {
            let num = srv.resolve(s(&p, "target")?)?;
            if let (Some(c), Some(rt)) = (conn, srv.pane_rt(num)) {
                rt.detach(c);
                srv.shares.presence_dirty.notify_one();
            }
            Ok(json!({}))
        }
        "pane.capture" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let rt = srv.terminal(num)?;
            let inner = rt.inner.lock();
            if let Some(b) = p.get("block") {
                let blocks = inner.term.blocks();
                let id = match b {
                    Value::String(x) if x == "last" => blocks
                        .iter()
                        .rev()
                        .find(|b| b.output_end.is_some())
                        .or(blocks.last())
                        .map(|b| b.id)
                        .ok_or_else(|| {
                            ApiErr::not_found("no command blocks (shell integration off?)")
                        })?,
                    Value::Number(n) => n.as_u64().ok_or_else(|| ApiErr::bad("bad block id"))?,
                    Value::String(x) => x
                        .parse()
                        .map_err(|_| ApiErr::bad("block must be \"last\" or an id"))?,
                    _ => return Err(ApiErr::bad("block must be \"last\" or an id")),
                };
                let text = inner
                    .term
                    .block_output(id)
                    .ok_or_else(|| ApiErr::not_found("no such block"))?;
                let text = match p.get("lines").and_then(Value::as_u64) {
                    Some(n) => tail_lines(&text, n as usize),
                    None => text,
                };
                return Ok(json!({ "text": text, "block": id }));
            }
            let sb = p
                .get("scrollback")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let lines = p.get("lines").and_then(Value::as_u64).map(|n| n as usize);
            Ok(json!({ "text": inner.term.text(sb || lines.is_some(), lines) }))
        }
        "pane.blocks" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let rt = srv.terminal(num)?;
            let blocks = rt.inner.lock().term.blocks();
            let last = p
                .get("last")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(blocks.len());
            let out: Vec<lb_proto::model::Block> = blocks[blocks.len().saturating_sub(last)..]
                .iter()
                .map(|b| lb_proto::model::Block {
                    id: b.id,
                    prompt_line: b.prompt_line,
                    cmd_line: b.cmd_line,
                    output_start: b.output_start,
                    output_end: b.output_end,
                    exit_code: b.exit_code,
                    command: b.command.clone(),
                    started_ms: b.started_ms,
                    ended_ms: b.ended_ms,
                })
                .collect();
            Ok(json!({ "blocks": out }))
        }
        "pane.clear" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let rt = srv.terminal(num)?;
            rt.clear();
            srv.forget_text(num);
            Ok(json!({}))
        }
        "pane.restart" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let pane = srv.restart_pane(num)?;
            Ok(json!({ "pane": pane }))
        }
        "pane.fork" => {
            let target = srv.resolve(s(&p, "target")?)?;
            let dir = match os(&p, "direction") {
                Some(d) => split_dir(&d).ok_or_else(|| ApiErr::bad("bad direction"))?,
                None => Direction::Right,
            };
            let rules = srv.config.read().resume_rules.clone();
            let still = srv.untouched(target);
            // A shell may be back at its prompt since the last look.
            if let Some(rt) = srv.pane_rt(target) {
                srv.check_foreground(&rt, Instant::now());
            }
            let (go, hint, command, agent, shell) = {
                let m = srv.model.lock();
                let x = m
                    .panes
                    .get(&target)
                    .ok_or_else(|| ApiErr::not_found("no such pane"))?;
                let go = crate::resume::fork(&m, target, &rules, still);
                let (go, hint) = match (go, m.typed.get(&target)) {
                    (Some(go), Some(t)) => match crate::typed::copied(x, t, go) {
                        Ok(go) => (Some(go), Vec::new()),
                        Err(hint) => (None, hint),
                    },
                    (go, _) => (go, Vec::new()),
                };
                let command = match &go {
                    Some(go) => go.command.clone(),
                    None if hint.is_empty() => x.resume.as_ref().unwrap_or(&x.command).clone(),
                    None => x.command.clone(),
                };
                let shell = m.shells.contains(&target);
                (go, hint, command, x.agent, shell)
            };
            let label = os(&p, "label").filter(|l| !l.is_empty());
            if let Some(l) = &label
                && lb_proto::model::pane_number(l).is_some()
            {
                return Err(ApiErr::bad("a label may not look like a pane id"));
            }
            let block = crate::tree::fork_block(srv, target, p.get("block"))?;
            let spec = NewPane {
                cwd: live_cwd(srv, target),
                command: if shell && pty::is_interactive_shell(&command) {
                    None
                } else {
                    Some(command)
                },
                label: label.clone(),
                ..Default::default()
            };
            let num = split_model(srv, target, dir, 0.5, &spec)?;
            if let Some(x) = srv.model.lock().panes.get_mut(&num) {
                x.lineage = Some(lb_proto::model::Lineage {
                    parent: format!("p{target}"),
                    block,
                    label,
                    origin: None,
                    forked_at: now_s(),
                    worktree: None,
                });
                if go.is_some() {
                    x.agent = x.agent.or(agent);
                }
            }
            let pane = srv.start_going(num, Vec::new(), hint, go)?;
            Ok(json!({ "pane": pane }))
        }
        _ => Err(unknown_method(method)),
    }
}

/// Commands and coordination: run, wait, status, notify, event subscriptions.
async fn job_call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "run" => {
            let command =
                command_param(&p, "command")?.ok_or_else(|| ApiErr::bad("missing `command`"))?;
            let split = os(&p, "split");
            let label = os(&p, "label");
            let env = env_param(&p);
            // Pick session (create one if there is none).
            let (si, active) = {
                let m = srv.model.lock();
                let si = match os(&p, "session") {
                    Some(sn) => Some(
                        m.find_session(&sn)
                            .ok_or_else(|| ApiErr::not_found("no such session"))?,
                    ),
                    None => m.active_session_index(),
                };
                let active = si.and_then(|si| {
                    let s = &m.sessions[si];
                    let t = s
                        .active_tab
                        .as_ref()
                        .and_then(|a| s.tabs.iter().find(|t| &t.id == a))
                        .or(s.tabs.first())?;
                    t.active_pane
                        .as_deref()
                        .and_then(lb_proto::model::pane_number)
                });
                (si, active)
            };
            // v0.2: split a given pane instead of the active one.
            let active = match os(&p, "target") {
                Some(t) => Some(srv.resolve(&t)?),
                None => active,
            };
            let resume = match p.get("resume") {
                None | Some(Value::Null) => None,
                Some(_) => Some(
                    command_param(&p, "resume")?
                        .ok_or_else(|| ApiErr::bad("resume must be a non-empty array"))?,
                ),
            };
            let agent: Option<lb_proto::model::Agent> =
                match p.get("agent") {
                    None | Some(Value::Null) => None,
                    Some(a) => Some(serde_json::from_value(a.clone()).map_err(|_| {
                        ApiErr::bad("agent must be claude|codex|gemini|aider|other")
                    })?),
                };
            let lineage = crate::tree::lineage_param(srv, &p)?;
            let focus = match p.get("focus") {
                None | Some(Value::Null) => true,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(ApiErr::bad("focus must be true or false")),
            };
            // An agent meant for a worktree must never end up in $HOME because that is gone.
            if let Some(w) = lineage.as_ref().and_then(|l| l.worktree.as_ref())
                && os(&p, "cwd").as_deref() == Some(w.path.as_str())
                && !std::path::Path::new(&w.path).is_dir()
            {
                return Err(ApiErr::not_found(format!("worktree {} is gone", w.path)));
            }
            let cwd = os(&p, "cwd").or_else(|| active.and_then(|a| live_cwd(srv, a)));
            let spec = NewPane {
                cwd,
                command: Some(command),
                label,
                ..Default::default()
            };
            let num = match (si, split.as_deref(), active) {
                (Some(_), Some(d), Some(a)) if d != "tab" => {
                    let dir = split_dir(d)
                        .ok_or_else(|| ApiErr::bad("split must be right|left|below|above|tab"))?;
                    let before = {
                        let m = srv.model.lock();
                        m.locate(&format!("p{a}")).map(|(si, ti)| {
                            let t = &m.sessions[si].tabs[ti];
                            (t.id.clone(), t.active_pane.clone(), t.zoomed.clone())
                        })
                    };
                    let num = split_model(srv, a, dir, 0.5, &spec)?;
                    if !focus && let Some((tab, active, zoomed)) = before {
                        let mut m = srv.model.lock();
                        if let Some((si, ti)) = m.find_tab(&tab) {
                            let t = &mut m.sessions[si].tabs[ti];
                            t.active_pane = active;
                            t.zoomed = zoomed;
                        }
                    }
                    num
                }
                (Some(si), _, _) => {
                    let mut m = srv.model.lock();
                    let num = m.alloc_pane();
                    srv.meta_pane(&mut m, &spec, num)?;
                    let title = spec.label.clone();
                    let tab = new_tab(&mut m, title, &format!("p{num}"));
                    let tid = tab.id.clone();
                    let sess = &mut m.sessions[si];
                    sess.tabs.push(tab);
                    if focus || sess.active_tab.is_none() {
                        sess.active_tab = Some(tid);
                    }
                    num
                }
                (None, _, _) => {
                    let mut m = srv.model.lock();
                    let num = m.alloc_pane();
                    srv.meta_pane(&mut m, &spec, num)?;
                    let sid = m.alloc_session();
                    let tab = new_tab(&mut m, spec.label.clone(), &format!("p{num}"));
                    m.sessions.push(Session {
                        id: sid.clone(),
                        name: sid.clone(),
                        active_tab: Some(tab.id.clone()),
                        tabs: vec![tab],
                        created_at: now_s(),
                    });
                    m.active_session = Some(sid);
                    num
                }
            };
            if resume.is_some() || agent.is_some() || lineage.is_some() {
                let mut m = srv.model.lock();
                if let Some(x) = m.panes.get_mut(&num) {
                    if resume.is_some() {
                        x.resume = resume;
                    }
                    if agent.is_some() {
                        x.agent = agent;
                    }
                    x.lineage = lineage;
                }
            }
            let pane = srv.start_pane(num, env, None)?;
            Ok(json!({ "pane": pane }))
        }
        "wait" => waited(srv, waiting(srv, &p)?).await,
        "status.set" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let state: StatusState =
                serde_json::from_value(p.get("state").cloned().unwrap_or(Value::Null))
                    .map_err(|_| ApiErr::bad("bad `state`"))?;
            let reason = os(&p, "reason");
            let rt = srv.terminal(num)?;
            srv.set_status(&rt, state, reason);
            Ok(json!({}))
        }
        "notify" => {
            let pane = match os(&p, "target") {
                Some(t) => Some(format!("p{}", srv.resolve(&t)?)),
                None => None,
            };
            // Same cleaning as OSC 9/777 text: no controls or bidi overrides, capped.
            srv.notify(
                pane.as_deref(),
                &lb_term::clean_text(&os(&p, "title").unwrap_or_default()),
                &lb_term::clean_text(&os(&p, "body").unwrap_or_default()),
            );
            Ok(json!({}))
        }
        "events.subscribe" => {
            let c = conn.ok_or_else(|| ApiErr::bad("needs a connection"))?;
            let kinds = p.get("kinds").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            });
            *c.filter.lock() = Some(Filter {
                kinds,
                session: os(&p, "session"),
            });
            if c.grant.get().is_none() && c.wants("notify").is_some() {
                for (title, body) in srv.take_notices() {
                    let d = json!({ "pane": null, "title": title, "body": body });
                    c.push_json(json!({ "event": "notify", "data": d }).to_string().into());
                }
            }
            Ok(json!({}))
        }
        _ => Err(unknown_method(method)),
    }
}

/// Configuration, actions, Lua, UI replies, clipboard and themes.
async fn config_call(
    srv: &Arc<Server>,
    conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "config.get" => Ok(json!(srv.config.read().result)),
        "config.reload" => {
            let err = crate::watch::reload(srv).await.map_err(ApiErr::internal)?;
            Ok(match err {
                Some(e) => json!({ "ok": false, "error": e }),
                None => json!({ "ok": true }),
            })
        }
        "config.set" => {
            // Settings UI: write one override to settings.lua (init.lua is never touched),
            // then reload. `value: null` removes the override.
            let key = s(&p, "key")?.to_string();
            let value = p.get("value").cloned().unwrap_or(Value::Null);
            // A value that does not load would take the whole file with it.
            lb_config::check::validate(&key, &value).map_err(ApiErr::bad)?;
            let home = srv.home.clone();
            tokio::task::spawn_blocking(move || lb_config::overrides::set(&home, &key, value))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
                .map_err(|e| ApiErr::bad(e.to_string()))?;
            let err = crate::watch::reload(srv).await.map_err(ApiErr::internal)?;
            Ok(match err {
                Some(e) => json!({ "ok": false, "error": e }),
                None => json!({ "ok": true }),
            })
        }
        "action.run" => {
            let name = s(&p, "name")?.to_string();
            if BUILTIN_ACTIONS.contains(&name.as_str()) || lb_config::is_builtin(&name) {
                return Ok(json!({ "builtin": true }));
            }
            let known = {
                let config = &srv.config.read().result;
                // A function that is bound to a key has a name as well, but is not in the palette.
                let bound = || config.keymap.iter().any(|b| b.action == name);
                config.actions.iter().any(|a| a.name == name)
                    || name.starts_with("lua.bind.") && bound()
            };
            if !known {
                return Err(ApiErr::not_found(format!("no action {name}")));
            }
            let lua = srv.scripts().await.map_err(ApiErr::internal)?;
            let (tx, rx) = std::sync::mpsc::channel();
            lua.run_action(
                &name,
                p.get("args").cloned().unwrap_or(Value::Null),
                p.get("context").cloned().unwrap_or(Value::Null),
                conn.map(|c| c.id),
                tx,
            );
            let r = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(3600)))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
                .map_err(|_| ApiErr::internal("action did not finish"))?;
            r.map(|v| json!({ "result": v })).map_err(ApiErr::internal)
        }
        "lua.exec" => {
            let code = s(&p, "code")?.to_string();
            let lua = srv.scripts().await.map_err(ApiErr::internal)?;
            let (tx, rx) = std::sync::mpsc::channel();
            lua.exec(code, conn.map(|c| c.id), tx);
            let r = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(3600)))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
                .map_err(|_| ApiErr::internal("script did not finish"))?;
            r.map(|v| json!({ "result": v })).map_err(ApiErr::bad)
        }
        "config.error" => {
            crate::log(&format!(
                "config: {}",
                os(&p, "message").unwrap_or_default()
            ));
            Ok(json!({}))
        }
        "ui.respond" => {
            let rid = s(&p, "request_id")?;
            let tx = srv
                .ui_pending
                .lock()
                .remove(rid)
                .map(|(_, tx)| tx)
                .ok_or_else(|| ApiErr::not_found("no such request"))?;
            let _ = tx.send(p.get("value").cloned().unwrap_or(Value::Null));
            Ok(json!({}))
        }
        "clipboard.set" => {
            let text = s(&p, "text")?;
            if text.len() > lb_term::MAX_CLIPBOARD_WRITE {
                return Err(ApiErr::bad("clipboard text too large"));
            }
            // `source` (optional, opaque) is echoed so a syncing client can drop its own mirrors.
            let mut ev = json!({ "text": text, "origin_host": srv.hostname });
            if let Some(src) = p.get("source").and_then(Value::as_str) {
                ev["source"] = json!(src);
            }
            srv.emit("clipboard", ev);
            Ok(json!({}))
        }
        "themes.list" => {
            let home = srv.home.clone();
            let themes = tokio::task::spawn_blocking(move || crate::luahost::themes(&home))
                .await
                .unwrap_or_default();
            Ok(json!({ "themes": themes }))
        }
        _ => Err(unknown_method(method)),
    }
}

/// Uploads, shell history, AI context and scrollback search.
async fn data_call(
    srv: &Arc<Server>,
    _conn: Option<&Arc<ConnQueue>>,
    method: &str,
    p: Value,
) -> ApiResult<Value> {
    match method {
        "fs.upload" => {
            let data = B64
                .decode(s(&p, "data_b64")?)
                .map_err(|_| ApiErr::bad("bad base64"))?;
            let more = p.get("more").and_then(Value::as_bool).unwrap_or(false);
            let srv2 = srv.clone();
            let id = os(&p, "upload_id");
            let name = os(&p, "name").unwrap_or_default();
            let r = tokio::task::spawn_blocking(move || match id {
                Some(id) => srv2
                    .uploads
                    .append(&id, &data, more)
                    .map(|path| (path, None)),
                None => srv2.uploads.start(&name, &data, more),
            })
            .await
            .map_err(|e| ApiErr::internal(e.to_string()))?;
            match r {
                Ok((path, uid)) => {
                    let mut v = json!({ "path": path.to_string_lossy() });
                    if let Some(u) = uid {
                        v["upload_id"] = json!(u);
                    }
                    Ok(v)
                }
                Err(upload::UploadError::TooLarge) => {
                    Err(ApiErr::bad("upload larger than 512 MiB"))
                }
                Err(upload::UploadError::NotFound) => Err(ApiErr::not_found("no such upload")),
                Err(upload::UploadError::Io(e)) => Err(ApiErr::internal(e)),
            }
        }
        "history.search" | "history.get" | "history.delete" | "history.prune" | "history.stats" => {
            let h = srv
                .history
                .get()
                .cloned()
                .ok_or_else(|| ApiErr::internal("history is unavailable"))?;
            let m = method.to_owned();
            tokio::task::spawn_blocking(move || match m.as_str() {
                "history.search" => h.search(crate::history::Query::from_params(&p)?),
                "history.get" => h.get(
                    p.get("id")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| ApiErr::bad("missing int param `id`"))?,
                ),
                "history.delete" => {
                    let id = p.get("id").and_then(Value::as_i64);
                    let mut q = crate::history::Query::from_params(&p)?;
                    if id.is_none() && p.get("all").and_then(Value::as_bool) == Some(true) {
                        q.since_ms = Some(0);
                    }
                    h.delete(q, id)
                }
                "history.prune" => h.prune(),
                _ => h.stats(),
            })
            .await
            .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        "ai.context" => {
            let srv = srv.clone();
            tokio::task::spawn_blocking(move || crate::ai::context(&srv, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        "history.private" => {
            let num = srv.resolve(s(&p, "target")?)?;
            let h = srv
                .history
                .get()
                .ok_or_else(|| ApiErr::internal("history is unavailable"))?;
            let id = format!("p{num}");
            let on = p
                .get("on")
                .and_then(Value::as_bool)
                .unwrap_or(!h.is_private(&id));
            h.set_private(&id, on);
            Ok(json!({ "pane": id, "private": on }))
        }
        "search.scrollback" => {
            let srv = srv.clone();
            tokio::task::spawn_blocking(move || crate::search::scrollback(&srv, &p))
                .await
                .map_err(|e| ApiErr::internal(e.to_string()))?
        }
        _ => Err(unknown_method(method)),
    }
}

pub(crate) fn unknown_method(method: &str) -> ApiErr {
    ApiErr::not_found(format!("unknown method {method}"))
}

fn tail_lines(text: &str, n: usize) -> String {
    let v: Vec<&str> = text.trim_end_matches('\n').lines().collect();
    v[v.len().saturating_sub(n)..].join("\n")
}

fn session_panes(s: &Session) -> Vec<u32> {
    let mut v = Vec::new();
    for t in &s.tabs {
        layout::leaves(&t.layout, &mut v);
    }
    v.iter()
        .filter_map(|x| lb_proto::model::pane_number(x))
        .collect()
}

/// Allocate a pane and split `target` in the model. The new pane gets roughly half the size.
fn split_model(
    srv: &Server,
    target: u32,
    dir: Direction,
    ratio: f32,
    spec: &NewPane,
) -> ApiResult<u32> {
    // A wild ratio (1e6, NaN) would size the new terminal at up to 65535 rows/cols before the
    // PTY clamp: a 1 GB grid from one request (docs/SECURITY.md).
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.05, 0.95)
    } else {
        0.5
    };
    let mut m = srv.model.lock();
    let tid = format!("p{target}");
    let (si, ti) = m
        .locate(&tid)
        .ok_or_else(|| ApiErr::not_found("pane not in a layout"))?;
    let (tc, tr) = m
        .panes
        .get(&target)
        .map(|x| (x.cols, x.rows))
        .unwrap_or((80, 24));
    let mut spec = spec.clone();
    match dir {
        Direction::Left | Direction::Right => {
            spec.cols = ((tc as f32 * ratio) as u16).clamp(2, 1000);
            spec.rows = tr;
        }
        _ => {
            spec.cols = tc;
            spec.rows = ((tr as f32 * ratio) as u16).clamp(1, 500);
        }
    }
    let num = m.alloc_pane();
    srv.meta_pane(&mut m, &spec, num)?;
    let nid = format!("p{num}");
    let tab = &mut m.sessions[si].tabs[ti];
    if !layout::split(&mut tab.layout, &tid, &nid, dir, ratio) {
        m.panes.remove(&num);
        m.shells.remove(&num);
        return Err(ApiErr::internal("split failed"));
    }
    tab.active_pane = Some(nid.clone());
    tab.zoomed = None;
    focus_in_model(&mut m, &nid);
    Ok(num)
}

/// `wait { until }` conditions (v0.6, docs/attention.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Until {
    /// Process exit, or status done / failed (the default).
    Done,
    Exit,
    /// Not working: idle, waiting, done or failed.
    Idle,
    /// Ready for input: a shell prompt, an agent or command asking (approval, input, bell).
    Prompt,
}

/// What a `wait` waits for, from the moment it was asked.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Waiting {
    pane: u32,
    until: Until,
    /// `fresh`: only what comes after so many commands and programs have ended.
    after: Option<u64>,
    /// `timeout_s`.
    #[serde(with = "lb_common::mono::opt")]
    end: Option<Instant>,
}

fn waiting(srv: &Server, p: &Value) -> ApiResult<Waiting> {
    let pane = srv.resolve(s(p, "target")?)?;
    let rt = srv.terminal(pane)?;
    let timeout = p
        .get("timeout_s")
        .and_then(Value::as_f64)
        .filter(|t| *t > 0.0);
    let until = match os(p, "until").as_deref() {
        None | Some("done") => Until::Done,
        Some("exit") => Until::Exit,
        Some("idle") => Until::Idle,
        Some("prompt") => Until::Prompt,
        Some(_) => return Err(ApiErr::bad("`until` is done, exit, idle or prompt")),
    };
    let fresh = p.get("fresh").and_then(Value::as_bool).unwrap_or(false);
    let ends = rt.wait_tx.borrow().ends;
    Ok(Waiting {
        pane,
        until,
        // From the input just sent, else from now.
        after: fresh.then(|| rt.take_sent().unwrap_or(ends).min(ends)),
        end: timeout.map(|t| Instant::now() + Duration::from_secs_f64(t.min(1e7))),
    })
}

async fn waited(srv: &Arc<Server>, w: Waiting) -> ApiResult<Value> {
    let gone = || ApiErr::not_found("pane closed");
    let mut rx = {
        let rt = srv.pane_rt(w.pane).ok_or_else(gone)?;
        rt.wait_tx.subscribe()
    };
    let over = async {
        loop {
            {
                let now = rx.borrow_and_update();
                if w.until.reached(&now, w.after) {
                    return Some(now.clone());
                }
            }
            if rx.changed().await.is_err() {
                return None;
            }
        }
    };
    let state = match w.end {
        Some(end) => tokio::time::timeout_at(end.into(), over)
            .await
            .map_err(|_| ApiErr::conflict("timeout"))?,
        None => over.await,
    };
    let state = state.ok_or_else(gone)?;
    let (status, attention) = {
        let m = srv.model.lock();
        match m.panes.get(&w.pane) {
            Some(x) => (json!(x.status), json!(x.attention)),
            None => (json!({ "state": state.state }), json!({})),
        }
    };
    Ok(json!({ "exit_code": state.exit_code, "status": status, "attention": attention }))
}

impl Until {
    /// With `fresh`, prompt / done / idle also need a command end or exit after the call.
    fn reached(self, w: &crate::pty::WaitState, fresh: Option<u64>) -> bool {
        use lb_proto::model::Need;
        if w.exit_code.is_some() {
            return true;
        }
        if fresh.is_some_and(|start| w.ends <= start) {
            return false;
        }
        match self {
            Until::Done => matches!(w.state, StatusState::Done | StatusState::Failed),
            Until::Exit => false,
            Until::Idle => w.state != StatusState::Working,
            Until::Prompt => w.need.is_some_and(|n| {
                matches!(n, Need::Prompt | Need::Approval | Need::Input | Need::Bell)
            }),
        }
    }
}

#[cfg(test)]
mod until_tests {
    use super::*;
    use crate::pty::WaitState;
    use lb_proto::model::Need;

    fn w(state: StatusState, need: Option<Need>, ends: u64) -> WaitState {
        WaitState {
            exit_code: None,
            state,
            need,
            ends,
        }
    }

    #[test]
    fn until_conditions() {
        let busy = w(StatusState::Working, None, 0);
        for u in [Until::Done, Until::Exit, Until::Idle, Until::Prompt] {
            assert!(!u.reached(&busy, None), "{u:?}");
            let mut x = busy.clone();
            x.exit_code = Some(1);
            assert!(u.reached(&x, Some(5)), "exit always ends {u:?}");
        }
        let prompt = w(StatusState::Done, Some(Need::Prompt), 2);
        assert!(Until::Prompt.reached(&prompt, None));
        assert!(Until::Idle.reached(&prompt, None));
        assert!(Until::Done.reached(&prompt, None));
        assert!(!Until::Exit.reached(&prompt, None));
        // fresh: the prompt that was already there does not count.
        assert!(!Until::Prompt.reached(&prompt, Some(2)));
        assert!(Until::Prompt.reached(&prompt, Some(1)));
        let stalled = w(StatusState::Working, Some(Need::Stalled), 0);
        assert!(!Until::Prompt.reached(&stalled, None));
        let asks = w(StatusState::Waiting, Some(Need::Approval), 0);
        assert!(Until::Prompt.reached(&asks, None) && Until::Idle.reached(&asks, None));
    }
}
