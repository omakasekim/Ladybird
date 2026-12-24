//! Session tree (pane lineage) and session export/import (v0.2, agents).
//!
//! - Every forked pane carries a [`Lineage`]: parent pane id, fork point (block id) and a branch
//!   label. [`tree`] turns those into a forest per session.
//! - [`export`] serialises one session (layout, commands, cwd, labels, lineage, scrollback) into a
//!   self-contained JSON document; `lb session export` compresses it with zstd.
//! - [`import`] rebuilds such a document as a new session, or as further tabs of one that is there
//!   (`into`). Imported files are untrusted: commands only run when the caller asks (`run: true`),
//!   and scrollback goes through [`sanitize_snapshot`] so it cannot answer queries, set the clipboard
//!   or a resume command.

use crate::layout;
use crate::server::{ApiErr, ApiResult, Model, NewPane, Server, lb_shell_join, now_s};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use lb_proto::model::{Agent, Lineage, Node, Pane, Session, Tab};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub const EXPORT_FORMAT: &str = "ladybird.session";
pub const EXPORT_VERSION: u64 = 1;
/// Raw scrollback bytes per export, all panes together. Base64 of this plus metadata stays under
/// the 16 MiB frame limit, so an export always fits in one response and one import request.
pub const SCROLLBACK_BUDGET: usize = 10 << 20;
/// Per pane, like `scrollback/<pane>.bin`.
pub const PANE_SCROLLBACK_CAP: usize = 4 << 20;
pub const MAX_IMPORT_PANES: usize = 256;
pub const MAX_IMPORT_TABS: usize = 64;
/// Below the text a pane was imported with; what the new program prints comes after it.
pub const IMPORTED: &str = "── imported ──";

// ---------------------------------------------------------------- lineage

/// The id of the last finished command block of a pane (or the last block at all).
pub fn last_block(srv: &Server, num: u32) -> Option<u64> {
    let rt = srv.pane_rt(num)?;
    let blocks = rt.inner.lock().term.blocks();
    blocks
        .iter()
        .rev()
        .find(|b| b.output_end.is_some())
        .or(blocks.last())
        .map(|b| b.id)
}

/// `block` param of `pane.fork`: absent or "last" = the parent's last block; a number = that id.
pub fn fork_block(srv: &Server, parent: u32, p: Option<&Value>) -> ApiResult<Option<u64>> {
    match p {
        None | Some(Value::Null) => Ok(last_block(srv, parent)),
        Some(Value::String(s)) if s == "last" => Ok(last_block(srv, parent)),
        Some(Value::String(s)) => s
            .parse()
            .map(Some)
            .map_err(|_| ApiErr::bad("block must be \"last\" or an id")),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| ApiErr::bad("bad block id")),
        Some(_) => Err(ApiErr::bad("block must be \"last\" or an id")),
    }
}

/// What a fork of `parent` runs: its resume command, else its command. A Claude Code fork
/// continues the parent's latest conversation in a new session (`--continue --fork-session`)
/// instead of replaying the first prompt or sharing the parent's conversation.
pub fn fork_command(parent: &Pane) -> Vec<String> {
    let base = parent
        .resume
        .clone()
        .unwrap_or_else(|| parent.command.clone());
    if parent.agent != Some(Agent::Claude) {
        return base;
    }
    let resuming = base
        .iter()
        .skip(1)
        .any(|a| matches!(a.as_str(), "--continue" | "-c" | "--resume" | "-r"));
    let mut cmd = if resuming {
        base
    } else {
        // Keep the executable (it may be a wrapper path); drop the prompt and flags. In a shell the
        // agent was typed.
        let own = parent
            .command
            .first()
            .filter(|_| !crate::pty::is_shell(&parent.command));
        vec![
            own.cloned().unwrap_or_else(|| "claude".into()),
            "--continue".into(),
        ]
    };
    if !cmd.iter().any(|a| a == "--fork-session") {
        cmd.push("--fork-session".into());
    }
    cmd
}

/// `lineage` param of `run`: `{ parent, block?, label?, origin?, worktree? }`. Without `origin`
/// the parent must be a pane of this server (id or label; stored as its id). With `worktree`
/// (`{ name, path, branch, repo, base? }`) the parent may be left out (stored as "").
pub fn lineage_param(srv: &Server, p: &Value) -> ApiResult<Option<Lineage>> {
    let Some(l) = p.get("lineage").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let worktree = match l.get("worktree") {
        None | Some(Value::Null) => None,
        Some(w) => Some(worktree_param(w)?),
    };
    let parent = l
        .get("parent")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let parent = match (parent, &worktree) {
        (Some(p), _) => p,
        (None, Some(_)) => "",
        (None, None) => return Err(ApiErr::bad("lineage.parent must be a pane id or label")),
    };
    let origin = l
        .get("origin")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != srv.hostname)
        .map(|s| clip(s, 128));
    let parent = match origin {
        _ if parent.is_empty() => String::new(),
        Some(_) => clip(parent, 128),
        None => format!("p{}", srv.resolve(parent)?),
    };
    let block = match l.get("block") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .ok_or_else(|| ApiErr::bad("lineage.block must be an id"))?,
        ),
    };
    Ok(Some(Lineage {
        parent,
        block,
        label: l
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, 128)),
        origin,
        forked_at: now_s(),
        worktree,
    }))
}

fn worktree_param(w: &Value) -> ApiResult<lb_proto::model::WorktreeRef> {
    let field = |k: &str, n: usize| -> ApiResult<String> {
        w.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, n))
            .ok_or_else(|| ApiErr::bad(format!("lineage.worktree.{k} must be a string")))
    };
    Ok(lb_proto::model::WorktreeRef {
        name: field("name", 128)?,
        path: field("path", 4096)?,
        branch: field("branch", 256)?,
        repo: field("repo", 4096)?,
        base: w
            .get("base")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| clip(s, 256)),
    })
}

fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

// ---------------------------------------------------------------- tree

fn session_pane_ids(s: &Session) -> Vec<String> {
    let mut v = Vec::new();
    for t in &s.tabs {
        layout::leaves(&t.layout, &mut v);
    }
    v
}

fn node_json(p: &Pane, tab: &str) -> Value {
    let mut o = json!({
        "pane": p.id,
        "tab": tab,
        "label": p.label,
        "title": p.title,
        "agent": p.agent,
        "status": p.status.state,
        "cwd": p.cwd,
    });
    if let Some(l) = &p.lineage {
        o["parent"] = json!(l.parent);
        o["block"] = json!(l.block);
        o["branch"] = json!(l.label);
        o["forked_at"] = json!(l.forked_at);
        if let Some(origin) = &l.origin {
            o["origin"] = json!(origin);
        }
        if let Some(w) = &l.worktree {
            o["worktree"] = json!(w);
        }
    }
    o
}

/// `session.tree { session? }` → `{ sessions: [{ id, name, roots: [Node] }] }` where
/// `Node = { pane, tab, label, title, agent, status, cwd, parent?, block?, branch?, forked_at?,
/// origin?, detached?: bool, children: [Node] }`. A pane whose parent is not in the session
/// (closed, in another session or on another server) is a root with `detached: true`.
pub fn tree(m: &Model, session: Option<&str>) -> ApiResult<Value> {
    let sessions: Vec<&Session> = match session {
        Some(s) => vec![
            m.find_session(s)
                .map(|i| &m.sessions[i])
                .ok_or_else(|| ApiErr::not_found("no such session"))?,
        ],
        None => m.sessions.iter().collect(),
    };
    let by_id: HashMap<&str, &Pane> = m.panes.values().map(|p| (p.id.as_str(), p)).collect();
    let mut out = Vec::new();
    for s in sessions {
        let mut tab_of: HashMap<String, String> = HashMap::new();
        for t in &s.tabs {
            let mut v = Vec::new();
            layout::leaves(&t.layout, &mut v);
            for id in v {
                tab_of.insert(id, t.id.clone());
            }
        }
        // Creation order (pane numbers are monotonic): siblings read oldest fork first,
        // whatever the split geometry.
        let mut ids: Vec<String> = session_pane_ids(s)
            .into_iter()
            .filter(|id| by_id.contains_key(id.as_str()))
            .collect();
        ids.sort_by_key(|id| lb_proto::model::pane_number(id).unwrap_or(u32::MAX));
        let present: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut roots: Vec<&str> = Vec::new();
        for id in &ids {
            let p = by_id[id.as_str()];
            match p.lineage.as_ref() {
                Some(l)
                    if l.origin.is_none()
                        && l.parent != *id
                        && present.contains(l.parent.as_str()) =>
                {
                    children
                        .entry(present.get(l.parent.as_str()).copied().unwrap_or_default())
                        .or_default()
                        .push(id.as_str());
                }
                _ => roots.push(id.as_str()),
            }
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut built = Vec::new();
        for r in &roots {
            built.push(build(r, &by_id, &children, &tab_of, &mut seen, 0));
        }
        // Cycles (only possible from hand-edited state) never reach a root: show them flat.
        for id in &ids {
            if !seen.contains(id.as_str()) {
                built.push(build(id, &by_id, &children, &tab_of, &mut seen, 0));
            }
        }
        out.push(json!({ "id": s.id, "name": s.name, "roots": built }));
    }
    Ok(json!({ "sessions": out }))
}

fn build<'a>(
    id: &'a str,
    by_id: &HashMap<&str, &'a Pane>,
    children: &HashMap<&str, Vec<&'a str>>,
    tab_of: &HashMap<String, String>,
    seen: &mut HashSet<&'a str>,
    depth: usize,
) -> Value {
    seen.insert(id);
    let p = by_id[id];
    let mut o = node_json(p, tab_of.get(id).map(String::as_str).unwrap_or(""));
    let detached = p.lineage.as_ref().is_some_and(|l| {
        l.origin.is_some()
            || (!l.parent.is_empty() && !children.values().any(|c| c.contains(&id)))
            || l.parent == id
    });
    if detached {
        o["detached"] = json!(true);
    }
    let mut kids = Vec::new();
    if depth < 256
        && let Some(c) = children.get(id)
    {
        for k in c {
            if !seen.contains(k) {
                kids.push(build(k, by_id, children, tab_of, seen, depth + 1));
            }
        }
    }
    o["children"] = Value::Array(kids);
    o
}

// ---------------------------------------------------------------- export

fn agent_name(a: Agent) -> &'static str {
    match a {
        Agent::Claude => "claude",
        Agent::Codex => "codex",
        Agent::Gemini => "gemini",
        Agent::Aider => "aider",
        Agent::Other => "other",
    }
}

/// Keep at most the last `cap` bytes, cut at a line start.
pub fn trim_to(snap: &[u8], cap: usize) -> &[u8] {
    if snap.len() <= cap {
        return snap;
    }
    let cut = snap.len() - cap;
    match snap[cut..].iter().position(|b| *b == b'\n') {
        Some(i) => &snap[cut + i + 1..],
        None => &snap[snap.len()..],
    }
}

/// `session.export { session?, scrollback?: bool }` → the session document (see docs/mcp.md).
pub fn export(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let with_scrollback = p.get("scrollback").and_then(Value::as_bool).unwrap_or(true);
    let (session, panes, shells) = {
        let m = srv.model.lock();
        let si = match p.get("session").and_then(Value::as_str) {
            Some(s) => m
                .find_session(s)
                .ok_or_else(|| ApiErr::not_found("no such session"))?,
            None => m
                .active_session_index()
                .ok_or_else(|| ApiErr::not_found("no session"))?,
        };
        let s = m.sessions[si].clone();
        let ids = session_pane_ids(&s);
        let panes: Vec<(u32, Pane)> = ids
            .iter()
            .filter_map(|id| {
                let n = lb_proto::model::pane_number(id)?;
                m.panes.get(&n).map(|p| (n, p.clone()))
            })
            .collect();
        let shells: HashSet<u32> = panes
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| m.shells.contains(n))
            .collect();
        (s, panes, shells)
    };
    let cap = (SCROLLBACK_BUDGET / panes.len().max(1)).min(PANE_SCROLLBACK_CAP);
    let mut out = Map::new();
    let mut bytes = 0usize;
    for (num, pane) in &panes {
        let mut o = json!({
            "label": pane.label,
            "title": pane.title,
            "cwd": pane.cwd,
            "command": pane.command,
            "resume": pane.resume,
            "agent": pane.agent.map(agent_name),
            "shell": shells.contains(num),
            "cols": pane.cols,
            "rows": pane.rows,
            "lineage": pane.lineage,
        });
        if with_scrollback && let Some(rt) = srv.pane_rt(*num) {
            let snap = rt.snapshot_all();
            let data = trim_to(&snap, cap);
            bytes += data.len();
            o["scrollback_b64"] = json!(B64.encode(data));
        }
        out.insert(pane.id.clone(), o);
    }
    let active_tab = session
        .active_tab
        .as_ref()
        .and_then(|a| session.tabs.iter().position(|t| &t.id == a))
        .unwrap_or(0);
    let tabs: Vec<Value> = session
        .tabs
        .iter()
        .map(|t| {
            json!({
                "title": t.title,
                "layout": t.layout,
                "active_pane": t.active_pane,
                "zoomed": t.zoomed,
            })
        })
        .collect();
    Ok(json!({
        "format": EXPORT_FORMAT,
        "version": EXPORT_VERSION,
        "exported_at": now_s(),
        "origin": { "hostname": srv.hostname, "version": lb_proto::VERSION },
        "session": { "name": session.name, "active_tab": active_tab, "tabs": tabs },
        "panes": out,
        "scrollback_bytes": bytes,
    }))
}

// ---------------------------------------------------------------- import

fn remap(node: Node, map: &HashMap<String, String>) -> Node {
    match node {
        Node::Pane { pane } => Node::Pane {
            pane: map.get(&pane).cloned().unwrap_or_default(),
        },
        Node::Split {
            split,
            ratios,
            children,
        } => Node::Split {
            split,
            ratios,
            children: children.into_iter().map(|c| remap(c, map)).collect(),
        },
    }
}

fn str_vec(v: Option<&Value>) -> Option<Vec<String>> {
    let a = v?.as_array()?;
    let out: Option<Vec<String>> = a
        .iter()
        .take(4096)
        .map(|x| x.as_str().map(String::from))
        .collect();
    out.filter(|v| !v.is_empty())
}

struct Plan {
    old: String,
    num: u32,
    prelude: Vec<u8>,
}

/// `session.import { doc, name?, into?, run?: bool }` → `{ session, panes: { old_id: new_id } }`.
/// With `into` the tabs are added to that session, and what is shown stays as it is.
pub fn import(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let doc = p
        .get("doc")
        .filter(|d| d.is_object())
        .ok_or_else(|| ApiErr::bad("missing `doc` (a session export)"))?;
    if doc.get("format").and_then(Value::as_str) != Some(EXPORT_FORMAT) {
        return Err(ApiErr::bad("not a Ladybird session export"));
    }
    let version = doc.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version == 0 || version > EXPORT_VERSION {
        return Err(ApiErr::bad(format!(
            "unsupported session export version {version} (this server reads {EXPORT_VERSION})"
        )));
    }
    let run = p.get("run").and_then(Value::as_bool).unwrap_or(false);
    let origin_host = doc
        .pointer("/origin/hostname")
        .and_then(Value::as_str)
        .map(|s| clip(s, 128));
    let dsess = doc
        .get("session")
        .ok_or_else(|| ApiErr::bad("missing session"))?;
    let dtabs = dsess
        .get("tabs")
        .and_then(Value::as_array)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ApiErr::bad("session has no tabs"))?;
    if dtabs.len() > MAX_IMPORT_TABS {
        return Err(ApiErr::bad(format!("more than {MAX_IMPORT_TABS} tabs")));
    }
    let dpanes = doc
        .get("panes")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiErr::bad("missing panes"))?;
    if dpanes.len() > MAX_IMPORT_PANES {
        return Err(ApiErr::bad(format!("more than {MAX_IMPORT_PANES} panes")));
    }

    // Parse and check every layout and every scrollback before touching the model.
    let mut layouts: Vec<(String, Node, Option<String>, Option<String>)> = Vec::new();
    let mut scrollbacks: HashMap<String, Vec<u8>> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();
    for t in dtabs {
        let node: Node = serde_json::from_value(t.get("layout").cloned().unwrap_or(Value::Null))
            .map_err(|e| ApiErr::bad(format!("bad layout: {e}")))?;
        let node = layout::sanitize(node).ok_or_else(|| ApiErr::bad("empty layout"))?;
        let mut leaves = Vec::new();
        layout::leaves(&node, &mut leaves);
        for id in leaves {
            if !dpanes.contains_key(&id) {
                return Err(ApiErr::bad(format!("layout names unknown pane {id:?}")));
            }
            if !used.insert(id.clone()) {
                return Err(ApiErr::bad(format!("pane {id:?} appears twice")));
            }
            if let Some(b) = dpanes[&id].get("scrollback_b64").and_then(Value::as_str) {
                let raw = B64
                    .decode(b)
                    .map_err(|_| ApiErr::bad(format!("bad scrollback for {id}")))?;
                scrollbacks.insert(id.clone(), raw);
            }
            order.push(id);
        }
        let title = t.get("title").and_then(Value::as_str).map(|s| clip(s, 256));
        let ap = t
            .get("active_pane")
            .and_then(Value::as_str)
            .map(String::from);
        let zoomed = t.get("zoomed").and_then(Value::as_str).map(String::from);
        layouts.push((title.unwrap_or_default(), node, ap, zoomed));
    }

    let mut map: HashMap<String, String> = HashMap::new();
    let mut plans: Vec<Plan> = Vec::new();
    let mut resumes: Vec<(u32, Option<Vec<String>>, Option<Lineage>)> = Vec::new();
    let sid = 'made: {
        let mut m = srv.model.lock();
        let into = match p.get("into").and_then(Value::as_str) {
            Some(s) => Some(
                m.find_session(s)
                    .ok_or_else(|| ApiErr::not_found("no such session"))?,
            ),
            None => None,
        };
        let mut taken: HashSet<String> = m.panes.values().filter_map(|p| p.label.clone()).collect();
        for old in &order {
            let d = &dpanes[old];
            let num = m.alloc_pane();
            map.insert(old.clone(), format!("p{num}"));
            let shell = d.get("shell").and_then(Value::as_bool).unwrap_or(false);
            let command = str_vec(d.get("command"));
            let resume = str_vec(d.get("resume"));
            let to_run = if run && !shell {
                resume.clone().or(command.clone())
            } else {
                None
            };
            let mut hint = Vec::new();
            if !shell
                && to_run.is_none()
                && let Some(c) = &command
            {
                hint.extend_from_slice(
                    format!(
                        "\x1b[2m(imported; was running: {})\x1b[0m\r\n",
                        clip(&lb_shell_join(c), 512)
                    )
                    .as_bytes(),
                );
            }
            let label = d
                .get("label")
                .and_then(Value::as_str)
                .filter(|l| !l.is_empty() && lb_proto::model::pane_number(l).is_none())
                .map(|l| unique_label(&clip(l, 64), &mut taken));
            let dim = |k: &str, lo: u64, hi: u64, def: u16| {
                d.get(k)
                    .and_then(Value::as_u64)
                    .map(|v| v.clamp(lo, hi) as u16)
                    .unwrap_or(def)
            };
            let spec = NewPane {
                cwd: d.get("cwd").and_then(Value::as_str).map(String::from),
                command: to_run.clone(),
                label,
                cols: dim("cols", 2, 1000, 80),
                rows: dim("rows", 1, 500, 24),
                ..Default::default()
            };
            srv.meta_pane(&mut m, &spec, num)?;
            let lineage: Option<Lineage> = d
                .get("lineage")
                .cloned()
                .and_then(|l| serde_json::from_value(l).ok());
            resumes.push((num, if to_run.is_some() { resume } else { None }, lineage));
            let mut prelude = Vec::new();
            if let Some(raw) = scrollbacks.remove(old) {
                prelude = sanitize_snapshot(trim_to(&raw, PANE_SCROLLBACK_CAP));
                if !prelude.is_empty() {
                    prelude.extend_from_slice(crate::pty::sane::SANE);
                    prelude
                        .extend_from_slice(format!("\r\n\x1b[2m{IMPORTED}\x1b[0m\r\n").as_bytes());
                }
            }
            prelude.extend_from_slice(&hint);
            plans.push(Plan {
                old: old.clone(),
                num,
                prelude,
            });
        }
        // Lineage: parents inside the import are remapped; others point back at the origin.
        for (num, resume, lineage) in resumes {
            if let Some(p) = m.panes.get_mut(&num) {
                p.resume = resume;
                p.lineage = lineage.map(|mut l| {
                    match map.get(&l.parent) {
                        Some(n) if l.origin.is_none() => l.parent = n.clone(),
                        _ => {
                            if l.origin.is_none() {
                                l.origin = origin_host.clone().or(Some("import".into()));
                            }
                        }
                    }
                    l.parent = clip(&l.parent, 128);
                    l.label = l.label.map(|s| clip(&s, 128));
                    l
                });
            }
        }
        let mut tabs = Vec::new();
        for (title, node, ap, zoomed) in layouts {
            let node = remap(node, &map);
            let mut leaves = Vec::new();
            layout::leaves(&node, &mut leaves);
            let pick = |x: Option<String>| {
                x.and_then(|x| map.get(&x).cloned())
                    .filter(|x| leaves.contains(x))
            };
            let active = pick(ap).or_else(|| leaves.first().cloned());
            let zoomed = pick(zoomed);
            tabs.push(Tab {
                id: m.alloc_tab(),
                title,
                layout: node,
                active_pane: active,
                zoomed,
            });
        }
        let active_tab = dsess
            .get("active_tab")
            .and_then(Value::as_u64)
            .and_then(|i| tabs.get(i as usize))
            .or(tabs.first())
            .map(|t| t.id.clone());
        if let Some(i) = into {
            let s = &mut m.sessions[i];
            s.tabs.extend(tabs);
            s.active_tab = s.active_tab.take().or(active_tab);
            break 'made s.id.clone();
        }
        let sid = m.alloc_session();
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| dsess.get("name").and_then(Value::as_str))
            .map(|s| clip(s, 128))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sid.clone());
        m.sessions.push(Session {
            id: sid.clone(),
            name,
            tabs,
            active_tab,
            created_at: now_s(),
        });
        m.active_session = Some(sid.clone());
        sid
    };
    let mut failed = Vec::new();
    for plan in plans {
        if let Err(e) = srv.start_pane(plan.num, Vec::new(), Some(&plan.prelude)) {
            failed.push(json!({ "pane": plan.old, "error": e.message }));
        }
    }
    srv.changed();
    let m = srv.model.lock();
    let session = m.sessions.iter().find(|s| s.id == sid).cloned();
    let panes: BTreeMap<&String, &String> = map.iter().collect();
    Ok(json!({ "session": session, "panes": panes, "failed": failed, "ran_commands": run }))
}

/// `l`, or `l-2`, `l-3`, ... when it is taken or reads as a pane id.
pub(crate) fn unique_label(l: &str, taken: &mut HashSet<String>) -> String {
    let mut cand = l.to_string();
    let mut i = 2;
    while taken.contains(&cand) || lb_proto::model::pane_number(&cand).is_some() {
        cand = format!("{l}-{i}");
        i += 1;
    }
    taken.insert(cand.clone());
    cand
}

// ---------------------------------------------------------------- sanitizer

/// Make untrusted terminal bytes (an imported snapshot) safe to replay into a pane.
///
/// Keeps text, colours/attributes (SGR), cursor movement, erase/insert/delete, scroll regions,
/// charset selection and cursor visibility. Drops everything that can reach outside the screen:
/// OSC (title, clipboard OSC 52, OSC 7711 status/resume/label, hyperlinks, notifications),
/// DCS/APC/PM/SOS strings, CSI queries that make the terminal answer into the PTY (DSR, DA,
/// window reports, kitty/xterm key queries), private mode switches (mouse, bracketed paste,
/// alt screen), C1 controls and C0 controls other than BS, TAB, LF and CR.
pub fn sanitize_snapshot(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    let n = input.len();
    let mut text_start = 0;
    while i < n {
        let b = input[i];
        if b != 0x1b && (b >= 0x20 || matches!(b, b'\t' | b'\n' | b'\r' | 0x08)) {
            i += 1;
            continue;
        }
        push_text(&mut out, &input[text_start..i]);
        if b != 0x1b {
            // Other C0 control (BEL, ENQ, SO/SI, ...): dropped.
            i += 1;
            text_start = i;
            continue;
        }
        i = escape(input, i, &mut out);
        text_start = i;
    }
    push_text(&mut out, &input[text_start..n]);
    out
}

/// Text: valid UTF-8 only, without C1 controls (U+0080..U+009F) or DEL.
fn push_text(out: &mut Vec<u8>, t: &[u8]) {
    if t.is_empty() {
        return;
    }
    match std::str::from_utf8(t) {
        Ok(s) if !s.chars().any(|c| ('\u{7f}'..='\u{9f}').contains(&c)) => out.extend_from_slice(t),
        _ => {
            let s = String::from_utf8_lossy(t);
            let mut buf = [0u8; 4];
            for c in s.chars() {
                if !('\u{7f}'..='\u{9f}').contains(&c) {
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
    }
}

/// Handle the escape sequence starting at `input[i] == ESC`; returns the index after it.
fn escape(input: &[u8], i: usize, out: &mut Vec<u8>) -> usize {
    let n = input.len();
    let Some(&k) = input.get(i + 1) else {
        return n;
    };
    match k {
        b'[' => {
            let mut j = i + 2;
            while j < n && (0x30..=0x3f).contains(&input[j]) {
                j += 1;
            }
            let params_end = j;
            while j < n && (0x20..=0x2f).contains(&input[j]) {
                j += 1;
            }
            let inter = params_end != j;
            let Some(&fin) = input.get(j) else {
                return n;
            };
            if !(0x40..=0x7e).contains(&fin) {
                // Malformed: drop the introducer, resume at the odd byte.
                return j;
            }
            let params = &input[i + 2..params_end];
            if !inter && params.len() <= 64 && csi_allowed(params, fin) {
                out.extend_from_slice(&input[i..=j]);
            }
            j + 1
        }
        // OSC, DCS, SOS, PM, APC: strings, dropped up to their terminator.
        b']' | b'P' | b'X' | b'^' | b'_' => {
            let mut j = i + 2;
            while j < n {
                match input[j] {
                    0x07 if k == b']' => return j + 1,
                    0x1b if input.get(j + 1) == Some(&b'\\') => return j + 2,
                    0x1b => return j,
                    _ => j += 1,
                }
            }
            n
        }
        // Charset designation: ESC ( B and friends.
        b'(' | b')' | b'*' | b'+' => match input.get(i + 2) {
            Some(&c) if (0x30..=0x7e).contains(&c) => {
                out.extend_from_slice(&input[i..i + 3]);
                i + 3
            }
            Some(_) => i + 2,
            None => n,
        },
        // Save/restore cursor, index, reverse index, next line, keypad modes.
        b'7' | b'8' | b'D' | b'E' | b'M' | b'=' | b'>' => {
            out.extend_from_slice(&input[i..i + 2]);
            i + 2
        }
        _ => i + 2,
    }
}

fn csi_allowed(params: &[u8], fin: u8) -> bool {
    let private = params.first().is_some_and(|c| b"<=>?".contains(c));
    if private {
        // Only cursor visibility and autowrap.
        return matches!(fin, b'h' | b'l') && matches!(params, b"?25" | b"?7");
    }
    match fin {
        // SGR, cursor movement and position, erase, insert/delete, scroll, scroll region,
        // save/restore cursor.
        b'm' | b'A' | b'B' | b'C' | b'D' | b'E' | b'F' | b'G' | b'H' | b'f' | b'd' | b'e'
        | b'a' | b'`' | b'J' | b'K' | b'X' | b'@' | b'P' | b'L' | b'M' | b'S' | b'T' | b'r'
        | b's' | b'u' => true,
        // Insert mode only (CSI 4 h/l); other ANSI modes are not needed for a picture.
        b'h' | b'l' => params == b"4",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_proto::model::{Status, StatusSource, StatusState};

    #[test]
    fn sanitizer_keeps_the_picture() {
        let s = b"\x1b[0m\x1b[1;31mred\x1b[0m plain\r\n\x1b[3;5H\x1b[2K\x1b[?25l\x1b(B\x1b7x\x1b8 \xea\xb0\x80 \xf0\x9f\x90\x9e";
        assert_eq!(sanitize_snapshot(s), s.to_vec());
    }

    #[test]
    fn sanitizer_drops_dangerous_sequences() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"a\x1b]52;c;aGVsbG8=\x07b", b"ab"),          // clipboard write
            (b"a\x1b]7711;resume=rm -rf ~\x1b\\b", b"ab"), // resume injection
            (b"a\x1b]0;title\x07b", b"ab"),                // title
            (b"a\x1b[6nb", b"ab"),                         // DSR (would answer)
            (b"a\x1b[cb\x1b[>cc", b"abc"),                 // DA1 / DA2
            (b"a\x1b[21tb", b"ab"),                        // title report
            (b"a\x1bP+q544e\x1b\\b", b"ab"),               // XTGETTCAP
            (b"a\x1b[?1049h\x1b[?2004h\x1b[?1000hb", b"ab"), // modes
            (b"a\x1b[?ub", b"ab"),                         // kitty kbd query
            (b"a\x05\x07\x0e\x0fb", b"ab"),                // ENQ BEL SO SI
            (b"a\xc2\x9b6nb", b"a6nb"),                    // UTF-8 C1 CSI
            (b"a\x9b6n\x9d0;x\x07b", b"a\xef\xbf\xbd6n\xef\xbf\xbd0;xb"), // raw C1 bytes
            (b"a\x1b]0;unterminated", b"a"),
            (b"a\x1b[1;2", b"a"),
            (b"a\x1b", b"a"),
            (b"a\x1b_apc\x1b\\b\x1b^pm\x1b\\c", b"abc"),
        ];
        for (inp, want) in cases {
            assert_eq!(
                sanitize_snapshot(inp),
                want.to_vec(),
                "input {:?}",
                String::from_utf8_lossy(inp)
            );
        }
    }

    #[test]
    fn sanitizer_survives_garbage() {
        // Deterministic pseudo-random bytes: never panics, never emits OSC/DCS or C0 junk.
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..200 {
            let mut v = Vec::new();
            for _ in 0..512 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let b = (x & 0xff) as u8;
                v.push(if b.is_multiple_of(5) { 0x1b } else { b });
            }
            let out = sanitize_snapshot(&v);
            assert!(std::str::from_utf8(&out).is_ok());
            assert!(!out.windows(2).any(|w| w == b"\x1b]" || w == b"\x1bP"));
            assert!(
                !out.iter()
                    .any(|b| *b < 0x20 && !matches!(b, 0x1b | b'\t' | b'\n' | b'\r' | 0x08))
            );
        }
    }

    #[test]
    fn trim_cuts_at_line_start() {
        assert_eq!(trim_to(b"abc", 10), b"abc");
        assert_eq!(trim_to(b"line1\nline2\nline3", 8), b"line3");
        assert_eq!(trim_to(b"nolinebreaks", 4), b"");
    }

    fn pane(id: &str, lineage: Option<(&str, Option<u64>)>) -> Pane {
        Pane {
            id: id.into(),
            label: None,
            title: id.into(),
            cwd: "/".into(),
            command: vec!["zsh".into()],
            pid: None,
            cols: 80,
            rows: 24,
            status: Status {
                state: StatusState::Idle,
                reason: None,
                since: 0,
                source: StatusSource::Heuristic,
            },
            agent: None,
            exit_code: None,
            resume: None,
            created_at: 0,
            git: None,
            lineage: lineage.map(|(p, b)| Lineage {
                parent: p.into(),
                block: b,
                label: Some(format!("from-{p}")),
                origin: None,
                forked_at: 1,
                worktree: None,
            }),
            attention: Default::default(),
        }
    }

    fn model(panes: Vec<Pane>, layout: Node) -> Model {
        let mut m = Model::default();
        for p in panes {
            let n = lb_proto::model::pane_number(&p.id).unwrap();
            m.panes.insert(n, p);
        }
        m.sessions.push(Session {
            id: "s1".into(),
            name: "main".into(),
            tabs: vec![Tab {
                id: "t1".into(),
                title: String::new(),
                layout,
                active_pane: None,
                zoomed: None,
            }],
            active_tab: Some("t1".into()),
            created_at: 0,
        });
        m
    }

    fn row(ids: &[&str]) -> Node {
        Node::Split {
            split: lb_proto::model::SplitDir::Row,
            ratios: vec![1.0 / ids.len() as f32; ids.len()],
            children: ids.iter().map(|i| layout::leaf(i)).collect(),
        }
    }

    #[test]
    fn tree_nests_forks_and_detaches_orphans() {
        let m = model(
            vec![
                pane("p1", None),
                pane("p2", Some(("p1", Some(4)))),
                pane("p3", Some(("p2", None))),
                pane("p4", Some(("p1", None))),
                pane("p5", Some(("p99", None))), // parent closed
            ],
            row(&["p1", "p2", "p3", "p4", "p5"]),
        );
        let t = tree(&m, Some("main")).unwrap();
        let roots = t.pointer("/sessions/0/roots").unwrap().as_array().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0]["pane"], "p1");
        let kids = roots[0]["children"].as_array().unwrap();
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0]["pane"], "p2");
        assert_eq!(kids[0]["block"], 4);
        assert_eq!(kids[0]["branch"], "from-p1");
        assert_eq!(kids[0]["children"][0]["pane"], "p3");
        assert_eq!(kids[1]["pane"], "p4");
        assert_eq!(roots[1]["pane"], "p5");
        assert_eq!(roots[1]["detached"], true);
        assert_eq!(roots[1]["parent"], "p99");
        assert!(tree(&m, Some("nope")).is_err());
    }

    #[test]
    fn tree_survives_cycles() {
        let m = model(
            vec![
                pane("p1", Some(("p2", None))),
                pane("p2", Some(("p1", None))),
                pane("p3", Some(("p3", None))),
            ],
            row(&["p1", "p2", "p3"]),
        );
        let t = tree(&m, None).unwrap();
        let roots = t.pointer("/sessions/0/roots").unwrap().as_array().unwrap();
        let mut seen = Vec::new();
        fn walk(v: &Value, out: &mut Vec<String>) {
            out.push(v["pane"].as_str().unwrap().to_string());
            for c in v["children"].as_array().unwrap() {
                walk(c, out);
            }
        }
        for r in roots {
            walk(r, &mut seen);
        }
        seen.sort();
        assert_eq!(seen, vec!["p1", "p2", "p3"]);
    }

    #[test]
    fn labels_are_made_unique() {
        let mut taken: HashSet<String> = ["a".to_string(), "a-2".to_string()].into();
        assert_eq!(unique_label("a", &mut taken), "a-3");
        assert_eq!(unique_label("b", &mut taken), "b");
        assert_eq!(unique_label("b", &mut taken), "b-2");
        assert_eq!(unique_label("p7", &mut taken), "p7-2");
    }
}
