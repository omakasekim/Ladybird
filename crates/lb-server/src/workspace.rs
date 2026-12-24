//! Workspaces (v0.6, docs/sessions.md): declarative layouts and what panes do on restore.
//!
//! - Layouts come from `ladybird.layout(name, spec)` in init.lua (source "config") and from
//!   `$LADYBIRD_HOME/layouts/<name>.json` (source "saved", written by `layout.save`). A config
//!   layout wins over a file of the same name, and `layout.save` refuses config names.
//! - `layout.load` builds a new session from a spec. Commands start only where the spec says
//!   (`run`, default true; saved layouts write `run = false`), or for all/none with `run`.
//! - Per pane the model keeps a [`PaneRestore`] (`Model.restore`, journaled with the meta):
//!   a pinned title (OSC titles are ignored) and `rerun` (restart the command when ladybirdd
//!   restarts, instead of the default shell). Layout env values are never persisted: a rerun
//!   pane from a config layout looks its env up again in the current config.
//! - Saved files never contain env values or scrollback; commands that contained secrets (the
//!   history redaction patterns) are stored redacted and marked `redacted`, and never run.

use crate::server::{ApiErr, ApiResult, Model, NewPane, Server, now_s};
use lb_config::layout::{
    self as spec, Command, FILE_FORMAT, FILE_VERSION, LayoutSpec, NodeSpec, PaneSpec, Restore,
    SplitKind, SplitSpec, TabSpec,
};
use lb_proto::model::{Node, Session, SplitDir, Tab};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// `Model.schema`: 2 = has `restore` (v0.6). Older snapshots read as 0.
pub const STATE_SCHEMA: u32 = 2;

/// What a pane does on restore, beyond the defaults (see module docs).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneRestore {
    /// Re-run the pane's command after a restart.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rerun: bool,
    /// Pinned title (from the layout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Config layout the pane came from, and its path in it (for env on rerun).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<usize>,
}

/// (name, summary, params), listed by `api.list`.
pub const METHODS: &[(&str, &str, &str)] = &[
    (
        "layout.list",
        "Workspace layouts from init.lua (`ladybird.layout`) and saved files",
        "{}",
    ),
    ("layout.get", "One layout's spec", r#"{"name":"string"}"#),
    (
        "layout.save",
        "Save a session's tabs, splits, cwds, titles and commands as a layout file (no env, no scrollback, secrets redacted)",
        r#"{"name":"string","session?":"id|name","force?":"bool (overwrite a saved file)"}"#,
    ),
    (
        "layout.load",
        "Open a layout as a new session (or return the session of that name if it exists); commands start where the layout says, or for all/none with `run`",
        r#"{"name":"string","session_name?":"string","run?":"bool","new?":"bool (always a new session)"}"#,
    ),
    (
        "layout.rename",
        "Rename a saved layout file",
        r#"{"name":"string","to":"string"}"#,
    ),
    (
        "layout.delete",
        "Delete a saved layout file",
        r#"{"name":"string"}"#,
    ),
];

pub fn call(srv: &Arc<Server>, method: &str, p: &Value) -> ApiResult<Value> {
    match method {
        "layout.list" => list(srv),
        "layout.get" => {
            let name = name_param(p)?;
            let (s, source) = find(srv, &name)?;
            Ok(json!({ "name": name, "source": source, "spec": s.to_value() }))
        }
        "layout.save" => save(srv, p),
        "layout.load" => load(srv, p),
        "layout.rename" => rename(srv, p),
        "layout.delete" => {
            let name = name_param(p)?;
            match std::fs::remove_file(file(srv, &name)) {
                Ok(()) => Ok(json!({ "name": name, "deleted": true })),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Err(ApiErr::not_found(format!("no saved layout {name}")))
                }
                Err(e) => Err(ApiErr::internal(e.to_string())),
            }
        }
        _ => Err(ApiErr::not_found(format!("unknown method {method}"))),
    }
}

fn name_param(p: &Value) -> ApiResult<String> {
    name_in(p, "name")
}

fn name_in(p: &Value, key: &str) -> ApiResult<String> {
    let n = p
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiErr::bad(format!("missing `{key}`")))?;
    if !spec::valid_name(n) {
        return Err(ApiErr::bad(format!(
            "bad layout name {n:?} (1-64 of A-Z a-z 0-9 . _ -, not starting with .)"
        )));
    }
    Ok(n.to_string())
}

fn dir(srv: &Server) -> PathBuf {
    srv.home.join("layouts")
}

fn file(srv: &Server, name: &str) -> PathBuf {
    dir(srv).join(format!("{name}.json"))
}

/// Largest layout file read (a saved file is a few KB).
const MAX_FILE: u64 = 4 << 20;

fn read_file(srv: &Server, name: &str) -> ApiResult<Option<(LayoutSpec, Value)>> {
    let path = file(srv, name);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ApiErr::internal(e.to_string())),
    };
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(ApiErr::bad(format!(
            "{}: not a layout file",
            path.display()
        )));
    }
    let raw = std::fs::read(&path).map_err(|e| ApiErr::internal(e.to_string()))?;
    let doc: Value = serde_json::from_slice(&raw)
        .map_err(|e| ApiErr::bad(format!("{}: {e}", path.display())))?;
    if doc.get("format").and_then(Value::as_str) != Some(FILE_FORMAT) {
        return Err(ApiErr::bad(format!(
            "{}: not a layout file",
            path.display()
        )));
    }
    let v = doc.get("version").and_then(Value::as_u64).unwrap_or(0);
    if v == 0 || v > FILE_VERSION {
        return Err(ApiErr::bad(format!(
            "{}: layout version {v} (this server reads up to {FILE_VERSION})",
            path.display()
        )));
    }
    let s = LayoutSpec::parse(doc.get("layout").unwrap_or(&Value::Null))
        .map_err(|e| ApiErr::bad(format!("{}: {e}", path.display())))?;
    Ok(Some((s, doc)))
}

/// A layout by name: init.lua first, then the saved file.
fn find(srv: &Server, name: &str) -> ApiResult<(LayoutSpec, &'static str)> {
    if let Some(s) = srv.config.read().layouts.get(name) {
        return Ok((s.clone(), "config"));
    }
    match read_file(srv, name)? {
        Some((s, _)) => Ok((s, "saved")),
        None => Err(ApiErr::not_found(format!("no layout {name}"))),
    }
}

fn list(srv: &Server) -> ApiResult<Value> {
    let mut out: BTreeMap<String, Value> = BTreeMap::new();
    for (name, s) in &srv.config.read().layouts {
        out.insert(
            name.clone(),
            json!({ "name": name, "source": "config", "tabs": s.tabs.len(), "panes": s.pane_count() }),
        );
    }
    if let Ok(rd) = std::fs::read_dir(dir(srv)) {
        for e in rd.flatten().take(4096) {
            let f = e.file_name();
            let Some(name) = f.to_str().and_then(|n| n.strip_suffix(".json")) else {
                continue;
            };
            if !spec::valid_name(name) {
                continue;
            }
            if let Some(o) = out.get_mut(name) {
                o["shadows_file"] = json!(true);
                continue;
            }
            let entry = match read_file(srv, name) {
                Ok(Some((s, doc))) => json!({
                    "name": name, "source": "saved", "tabs": s.tabs.len(),
                    "panes": s.pane_count(), "saved_at": doc.get("saved_at"),
                }),
                Ok(None) => continue,
                Err(e) => json!({ "name": name, "source": "saved", "error": e.message }),
            };
            out.insert(name.to_string(), entry);
        }
    }
    Ok(json!({ "layouts": out.into_values().collect::<Vec<_>>() }))
}

// ---------------------------------------------------------------- save

fn save(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let name = name_param(p)?;
    let force = p.get("force").and_then(Value::as_bool).unwrap_or(false);
    if srv.config.read().layouts.contains_key(&name) {
        return Err(ApiErr::conflict(format!(
            "init.lua defines layout {name}; save under another name"
        )));
    }
    let path = file(srv, &name);
    if !force && std::fs::symlink_metadata(&path).is_ok() {
        return Err(ApiErr::conflict(format!(
            "layout {name} exists (force to overwrite)"
        )));
    }
    let settings = srv.config.read().result.settings.clone();
    let mut redacted = 0usize;
    let layout = {
        let m = srv.model.lock();
        let si = match p.get("session").and_then(Value::as_str) {
            Some(s) => m
                .find_session(s)
                .ok_or_else(|| ApiErr::not_found(format!("no session {s}")))?,
            None => m
                .active_session_index()
                .ok_or_else(|| ApiErr::not_found("no session"))?,
        };
        let s = &m.sessions[si];
        let tabs = s
            .tabs
            .iter()
            .map(|t| TabSpec {
                title: Some(t.title.clone()).filter(|x| !x.is_empty()),
                cwd: None,
                env: BTreeMap::new(),
                layout: Some(node_spec(&m, &t.layout, t, &settings, &mut redacted)),
                focus: s.active_tab.as_deref() == Some(t.id.as_str()) && s.tabs.len() > 1,
            })
            .collect();
        LayoutSpec {
            session: Some(s.name.clone()),
            cwd: None,
            env: BTreeMap::new(),
            tabs,
        }
    };
    let doc = json!({
        "format": FILE_FORMAT,
        "version": FILE_VERSION,
        "name": name,
        "saved_at": now_s(),
        "layout": layout.to_value(),
    });
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| ApiErr::internal(e.to_string()))?;
    lb_common::fs::make_private_dir(&dir(srv)).map_err(|e| ApiErr::internal(e.to_string()))?;
    lb_common::fs::write_atomic(&path, &bytes, 0o600)
        .map_err(|e| ApiErr::internal(e.to_string()))?;
    Ok(json!({
        "name": name,
        "path": path.to_string_lossy(),
        "tabs": layout.tabs.len(),
        "panes": layout.pane_count(),
        "redacted": redacted,
    }))
}

/// Rename a saved layout. Never replaces another one, and the old file goes away only once the
/// new one is on disk.
fn rename(srv: &Server, p: &Value) -> ApiResult<Value> {
    let (name, to) = (name_in(p, "name")?, name_in(p, "to")?);
    if name == to {
        return Ok(json!({ "name": to, "renamed": false }));
    }
    for (n, what) in [(&name, "is defined in"), (&to, "is taken by")] {
        if srv.config.read().layouts.contains_key(n) {
            return Err(ApiErr::conflict(format!("layout {n} {what} init.lua")));
        }
    }
    let Some((_, mut doc)) = read_file(srv, &name)? else {
        return Err(ApiErr::not_found(format!("no saved layout {name}")));
    };
    let (from, dest) = (file(srv, &name), file(srv, &to));
    // A name that differs only in case is the same file on macOS and Windows.
    let same = name.eq_ignore_ascii_case(&to)
        && match (std::fs::canonicalize(&from), std::fs::canonicalize(&dest)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
    if !same && std::fs::symlink_metadata(&dest).is_ok() {
        return Err(ApiErr::conflict(format!("layout {to} exists")));
    }
    doc["name"] = json!(to);
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| ApiErr::internal(e.to_string()))?;
    let io = |e: std::io::Error| ApiErr::internal(e.to_string());
    if same {
        std::fs::rename(&from, &dest).map_err(io)?;
        lb_common::fs::write_atomic(&dest, &bytes, 0o600).map_err(io)?;
    } else {
        lb_common::fs::write_atomic(&dest, &bytes, 0o600).map_err(io)?;
        std::fs::remove_file(&from).map_err(io)?;
    }
    Ok(json!({ "name": to, "renamed": true }))
}

fn node_spec(m: &Model, n: &Node, tab: &Tab, settings: &Value, redacted: &mut usize) -> NodeSpec {
    match n {
        Node::Split {
            split,
            ratios,
            children,
        } => NodeSpec::Split(SplitSpec {
            split: match split {
                SplitDir::Row => SplitKind::Row,
                SplitDir::Column => SplitKind::Column,
            },
            ratios: Some(ratios.clone()).filter(|r| r.len() == children.len()),
            children: children
                .iter()
                .map(|c| node_spec(m, c, tab, settings, redacted))
                .collect(),
        }),
        Node::Pane { pane } => {
            let num = lb_proto::model::pane_number(pane);
            let Some((num, p)) = num.and_then(|n| m.panes.get(&n).map(|p| (n, p))) else {
                return NodeSpec::Pane(PaneSpec::default());
            };
            let r = m.restore.get(&num);
            let shell = m.shells.contains(&num);
            let mut out = PaneSpec {
                title: r.and_then(|r| r.title.clone()),
                label: p.label.clone(),
                cwd: Some(p.cwd.clone()).filter(|c| !c.is_empty()),
                focus: tab.active_pane.as_deref() == Some(pane.as_str())
                    && !matches!(tab.layout, Node::Pane { .. }),
                ..Default::default()
            };
            if !shell {
                let cmd = p.resume.clone().unwrap_or_else(|| p.command.clone());
                let (cmd, hit) = redact_argv(settings, cmd);
                out.redacted = hit;
                *redacted += usize::from(hit);
                out.command = Some(cmd);
                let rerun = !hit && r.is_some_and(|r| r.rerun);
                out.run = Some(rerun);
                if rerun {
                    out.restore = Restore::Rerun;
                }
            }
            NodeSpec::Pane(out)
        }
    }
}

/// The command to save, with secrets replaced (history patterns); true when anything was cut.
/// Patterns like `--token abc` span words, so the check runs on the joined command line, and a
/// hit stores that redacted line (it is never run).
fn redact_argv(settings: &Value, argv: Vec<String>) -> (Command, bool) {
    let mut line = crate::server::lb_shell_join(&argv);
    if crate::history::redact_with(settings, &mut line) > 0 {
        return (Command::Line(line), true);
    }
    (Command::Argv(argv), false)
}

// ---------------------------------------------------------------- load

struct Started {
    num: u32,
    env: Vec<(String, String)>,
    prelude: Vec<u8>,
}

struct Build<'a> {
    srv: &'a Arc<Server>,
    spec: &'a LayoutSpec,
    name: &'a str,
    config: bool,
    run: Option<bool>,
    home: String,
    taken: HashSet<String>,
    started: Vec<Started>,
    warnings: Vec<String>,
}

impl Build<'_> {
    fn node(
        &mut self,
        m: &mut Model,
        n: &NodeSpec,
        path: &mut Vec<usize>,
        cwd: Option<&str>,
        focus: &mut Option<String>,
    ) -> ApiResult<Node> {
        match n {
            NodeSpec::Split(s) => {
                let mut children = Vec::with_capacity(s.children.len());
                for (i, c) in s.children.iter().enumerate() {
                    path.push(i);
                    let r = self.node(m, c, path, cwd, focus);
                    path.pop();
                    children.push(r?);
                }
                Ok(Node::Split {
                    split: match s.split {
                        SplitKind::Row => SplitDir::Row,
                        SplitKind::Column => SplitDir::Column,
                    },
                    ratios: s.normalized_ratios(),
                    children,
                })
            }
            NodeSpec::Pane(ps) => {
                let id = self.pane(m, ps, path, cwd)?;
                if ps.focus && focus.is_none() {
                    *focus = Some(id.clone());
                }
                Ok(Node::Pane { pane: id })
            }
        }
    }

    fn pane(
        &mut self,
        m: &mut Model,
        ps: &PaneSpec,
        path: &[usize],
        cwd: Option<&str>,
    ) -> ApiResult<String> {
        let cwd = spec::resolve_cwd(cwd, ps.cwd.as_deref(), &self.home);
        if let Some(c) = &cwd
            && !std::path::Path::new(c).is_dir()
        {
            self.warnings
                .push(format!("{}: no directory {c}; using home", path_str(path)));
        }
        let argv = match &ps.command {
            None => None,
            Some(Command::Argv(a)) => Some(a.clone()),
            Some(Command::Line(l)) => {
                crate::api::command_param(&json!({ "c": l }), "c").unwrap_or(None)
            }
        };
        let run = argv.is_some() && !ps.redacted && self.run.unwrap_or(ps.run.unwrap_or(true));
        let label = ps
            .label
            .as_deref()
            .map(|l| crate::tree::unique_label(l, &mut self.taken));
        let spec = NewPane {
            cwd,
            command: if run { argv.clone() } else { None },
            label,
            ..Default::default()
        };
        let num = m.alloc_pane();
        let pane = self.srv.meta_pane(m, &spec, num)?;
        if let Some(p) = m.panes.get_mut(&num) {
            if let Some(t) = &ps.title {
                p.title = t.clone();
            }
            if run && ps.resume.is_some() {
                p.resume = ps.resume.clone();
            }
        }
        let rerun = run && ps.restore == Restore::Rerun;
        if rerun || ps.title.is_some() {
            m.restore.insert(
                num,
                PaneRestore {
                    rerun,
                    title: ps.title.clone(),
                    layout: (rerun && self.config).then(|| self.name.to_string()),
                    path: if rerun && self.config {
                        path.to_vec()
                    } else {
                        Vec::new()
                    },
                },
            );
        }
        let mut prelude = Vec::new();
        if let (false, Some(a)) = (run, &argv) {
            let why = if ps.redacted {
                "secrets were redacted"
            } else {
                "not started"
            };
            prelude.extend_from_slice(
                format!(
                    "\x1b[2m(layout {}: {} — {why})\x1b[0m\r\n",
                    self.name,
                    crate::server::lb_shell_join(a)
                )
                .as_bytes(),
            );
        }
        self.started.push(Started {
            num,
            env: self.spec.env_at(path),
            prelude,
        });
        Ok(pane.id)
    }
}

fn path_str(path: &[usize]) -> String {
    let mut s = format!("tabs[{}]", path.first().copied().unwrap_or(0));
    for i in path.iter().skip(1) {
        s.push_str(&format!(".children[{i}]"));
    }
    s
}

fn load(srv: &Arc<Server>, p: &Value) -> ApiResult<Value> {
    let name = name_param(p)?;
    let (spec, source) = find(srv, &name)?;
    let session_name = p
        .get("session_name")
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| spec.session.clone())
        .unwrap_or_else(|| name.clone());
    let run = p.get("run").and_then(Value::as_bool);
    let always_new = p.get("new").and_then(Value::as_bool).unwrap_or(false);
    let mut b = Build {
        srv,
        spec: &spec,
        name: &name,
        config: source == "config",
        run,
        home: crate::pty::home_dir(),
        taken: HashSet::new(),
        started: Vec::new(),
        warnings: Vec::new(),
    };
    let (sid, mut goes) = {
        let mut m = srv.model.lock();
        if !always_new && let Some(si) = m.sessions.iter().position(|s| s.name == session_name) {
            let s = m.sessions[si].clone();
            m.active_session = Some(s.id.clone());
            drop(m);
            srv.changed();
            return Ok(json!({ "session": s, "created": false, "source": source }));
        }
        b.taken = m.panes.values().filter_map(|p| p.label.clone()).collect();
        let mut tabs = Vec::with_capacity(spec.tabs.len());
        let mut active_tab = None;
        let mut failed = None;
        for (ti, t) in spec.tabs.iter().enumerate() {
            let cwd = spec::resolve_cwd(spec.cwd.as_deref(), t.cwd.as_deref(), &b.home);
            let leaf = NodeSpec::Pane(PaneSpec::default());
            let node = t.layout.as_ref().unwrap_or(&leaf);
            let mut focus = None;
            let mut path = vec![ti];
            match b.node(&mut m, node, &mut path, cwd.as_deref(), &mut focus) {
                Ok(layout) => {
                    let mut leaves = Vec::new();
                    crate::layout::leaves(&layout, &mut leaves);
                    let tab = Tab {
                        id: m.alloc_tab(),
                        title: t.title.clone().unwrap_or_default(),
                        active_pane: focus.or_else(|| leaves.first().cloned()),
                        layout,
                        zoomed: None,
                    };
                    if t.focus && active_tab.is_none() {
                        active_tab = Some(tab.id.clone());
                    }
                    tabs.push(tab);
                }
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        if let Some(e) = failed {
            // Undo the panes this load put in the model (none has a process yet).
            for s in b.started.drain(..) {
                m.panes.remove(&s.num);
                m.shells.remove(&s.num);
                m.restore.remove(&s.num);
            }
            return Err(e);
        }
        let sid = m.alloc_session();
        let active_tab = active_tab.or_else(|| tabs.first().map(|t| t.id.clone()));
        m.sessions.push(Session {
            id: sid.clone(),
            name: session_name,
            tabs,
            active_tab,
            created_at: now_s(),
        });
        m.active_session = Some(sid.clone());
        let nums: Vec<u32> = b.started.iter().map(|s| s.num).collect();
        (sid, crate::resume::start(&mut m, &nums))
    };
    let mut failed = Vec::new();
    let mut panes = Vec::new();
    for s in std::mem::take(&mut b.started) {
        match srv.start_going(s.num, s.env, s.prelude, goes.remove(&s.num)) {
            Ok(p) => panes.push(p.id),
            Err(e) => failed.push(json!({ "pane": format!("p{}", s.num), "error": e.message })),
        }
    }
    srv.changed();
    let m = srv.model.lock();
    let session = m.sessions.iter().find(|s| s.id == sid).cloned();
    Ok(json!({
        "session": session,
        "created": true,
        "source": source,
        "panes": panes,
        "failed": failed,
        "warnings": b.warnings,
    }))
}

// ---------------------------------------------------------------- restore

/// Command and env for a `rerun` pane on restore, or None (the default handling applies).
pub fn rerun_plan(srv: &Server, r: &PaneRestore) -> Option<Vec<(String, String)>> {
    if !r.rerun {
        return None;
    }
    let env = r
        .layout
        .as_deref()
        .and_then(|l| srv.config.read().layouts.get(l).map(|s| s.env_at(&r.path)))
        .unwrap_or_default();
    Some(env)
}

/// The restore entries worth keeping: those of panes still in the model.
pub fn live_restore(m: &Model) -> Vec<(u32, PaneRestore)> {
    m.restore
        .iter()
        .filter(|(n, _)| m.panes.contains_key(n))
        .map(|(n, r)| (*n, r.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::{Batch, Meta, Op, apply};

    /// Journal records carry the restore map inside the internally tagged `Op`: it must decode
    /// (integer map keys there do not), and replay must rebuild it.
    #[test]
    fn restore_entries_survive_a_journal_record() {
        let r = PaneRestore {
            rerun: true,
            title: Some("server".into()),
            layout: Some("svc".into()),
            path: vec![0, 1],
        };
        let meta = Meta {
            next_pane: 7,
            restore: vec![(7, r.clone())],
            ..Default::default()
        };
        let bytes = serde_json::to_vec(&Batch {
            seq: 1,
            ops: vec![Op::Meta { meta }],
        })
        .unwrap();
        let b: Batch = serde_json::from_slice(&bytes).unwrap();
        let mut m = Model::default();
        for op in b.ops {
            apply(&mut m, op);
        }
        assert_eq!(m.restore.get(&7), Some(&r));
        // The snapshot form (a map with string keys) reads back too.
        let snap = serde_json::to_value(&m).unwrap();
        let back: Model = serde_json::from_value(snap).unwrap();
        assert_eq!(back.restore.get(&7), Some(&r));
        // Old snapshots have neither field.
        let old: Model = serde_json::from_value(json!({
            "sessions": [], "panes": {}, "next_session": 0, "next_tab": 0, "next_pane": 0
        }))
        .unwrap();
        assert_eq!((old.schema, old.restore.len()), (0, 0));
    }

    #[test]
    fn secrets_are_redacted_as_a_line() {
        let settings = json!({});
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (c, hit) = redact_argv(&settings, v(&["deploy", "--token", "abcdef123456"]));
        assert!(hit);
        let Command::Line(l) = c else { panic!() };
        assert!(!l.contains("abcdef123456"), "{l}");
        let (c, hit) = redact_argv(&settings, v(&["cargo", "test"]));
        assert!(!hit);
        assert_eq!(c, Command::Argv(v(&["cargo", "test"])));
    }
}
