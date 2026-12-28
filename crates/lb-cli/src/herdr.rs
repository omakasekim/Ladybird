//! What herdr (a terminal workspace manager) says about itself, for `lb import herdr`.
//!
//! Only its own command is asked, and only what changes nothing there: `api snapshot`, `pane layout`,
//! `pane process-info` and `session list`. Its files are never opened. The answer comes from another
//! program, or from a file somebody sent, so it is checked like anything from outside: size, counts,
//! depth, ids, paths and control characters. Titles and command lines are not read, since they can
//! hold secrets.

use crate::text;
use anyhow::{Result, bail};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The protocol of herdr's answers this was written for (herdr 0.9).
pub const PROTOCOL: u64 = 22;
/// herdr answers within milliseconds. A busy computer takes longer, but not this long.
const PATIENCE: Duration = Duration::from_secs(10);
/// A snapshot of hundreds of panes has a few hundred kB.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
/// Workspaces, tabs or panes.
const MAX_ITEMS: usize = 2000;
const MAX_SESSIONS: usize = 64;
const MAX_NOTES: usize = 20;
/// Panes in one tab: as many as a session document takes.
const MAX_TAB_PANES: usize = 256;
/// How often the direction may change on the way to a pane.
const MAX_DEPTH: usize = 16;
/// Of the width or height of a split. No window has room for less.
const MIN_SHARE: f64 = 1e-4;
const MAX_ID: usize = 64;
const MAX_TALK: usize = 200;
const MAX_PATH: usize = 4096;

#[derive(Clone, Debug, Default)]
pub struct Herd {
    pub version: String,
    /// 0 when it is not said.
    pub protocol: u64,
    pub spaces: Vec<Space>,
    /// The tab that is shown.
    pub focus: Option<String>,
    /// What could not be used, in words.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Space {
    pub id: String,
    pub name: String,
    pub tabs: Vec<Tab>,
    /// The tab it shows.
    pub active: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: String,
    pub number: u64,
    /// `None` when it only has the number that herdr gives by itself.
    pub name: Option<String>,
    pub panes: Vec<Pane>,
    pub tree: Tree,
    /// Whether `tree` is what herdr shows. If not, nothing usable was said about it.
    pub divided: bool,
    pub active: Option<String>,
    pub zoomed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub id: String,
    /// The name its user gave it.
    pub name: Option<String>,
    /// Where its shell is.
    pub folder: Option<String>,
    /// Where the program in front is.
    pub front_folder: Option<String>,
    /// The agent that runs in it now.
    pub agent: Option<String>,
    pub talk: Option<Talk>,
}

/// An agent's conversation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Talk {
    pub agent: String,
    pub value: String,
    /// `value` is the path of a file, not an id.
    pub path: bool,
}

/// How a tab is divided.
#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Pane(String),
    Split {
        /// Side by side, else one above the other.
        across: bool,
        /// Shares of the whole, which add up to 1.
        parts: Vec<(f64, Tree)>,
    },
}

impl Tree {
    /// Two halves. A half that is divided in the same direction is taken apart, because a split in
    /// Ladybird holds any number of panes.
    fn two(across: bool, first: f64, a: Tree, b: Tree) -> Tree {
        let mut parts = Vec::new();
        for (share, half) in [(first, a), (1.0 - first, b)] {
            match half {
                Tree::Split {
                    across: x,
                    parts: inner,
                } if x == across => parts.extend(inner.into_iter().map(|(s, t)| (s * share, t))),
                half => parts.push((share, half)),
            }
        }
        Tree::Split { across, parts }
    }

    /// All side by side, equally wide.
    fn even(panes: &[Pane]) -> Tree {
        match panes {
            [one] => Tree::Pane(one.id.clone()),
            _ => Tree::Split {
                across: true,
                parts: panes
                    .iter()
                    .map(|p| (1.0 / panes.len() as f64, Tree::Pane(p.id.clone())))
                    .collect(),
            },
        }
    }

    /// Whether it can be shown: not divided endlessly, and something is left of every pane.
    fn usable(&self, depth: usize) -> bool {
        match self {
            Tree::Pane(_) => true,
            Tree::Split { parts, .. } => {
                depth < MAX_DEPTH
                    && parts
                        .iter()
                        .all(|(share, t)| *share >= MIN_SHARE && t.usable(depth + 1))
            }
        }
    }

    /// The same without the panes that `keep` refuses; the others fill the room.
    pub fn only(&self, keep: &dyn Fn(&str) -> bool) -> Option<Tree> {
        match self {
            Tree::Pane(id) => keep(id).then(|| self.clone()),
            Tree::Split { across, parts } => {
                let mut left: Vec<(f64, Tree)> = Vec::new();
                for (share, t) in parts {
                    match t.only(keep) {
                        Some(Tree::Split {
                            across: x,
                            parts: inner,
                        }) if x == *across => {
                            left.extend(inner.into_iter().map(|(s, t)| (s * share, t)));
                        }
                        Some(t) => left.push((*share, t)),
                        None => {}
                    }
                }
                let sum: f64 = left.iter().map(|(s, _)| s).sum();
                match left.len() {
                    0 => None,
                    1 => left.pop().map(|(_, t)| t),
                    _ => Some(Tree::Split {
                        across: *across,
                        parts: left.into_iter().map(|(s, t)| (s / sum, t)).collect(),
                    }),
                }
            }
        }
    }
}

// ------------------------------------------------------------------ asking

/// Why herdr did not answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// There is no `herdr` on the PATH.
    Missing,
    /// It is installed, but does not run. What it says about that.
    Off(String),
    Other(String),
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trouble::Missing => write!(f, "there is no herdr on the PATH"),
            Trouble::Off(_) => write!(f, "herdr is not running"),
            Trouble::Other(said) => write!(f, "{said}"),
        }
    }
}

/// What is in front in a pane of herdr.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Front {
    /// The pane's own shell, waiting.
    Shell,
    /// The name of a program, never its arguments.
    Program(String),
    Unknown,
}

/// herdr's command, and which of its sessions it is asked about.
pub struct Herdr {
    session: Option<String>,
}

impl Herdr {
    pub fn new(session: Option<String>) -> Result<Herdr> {
        if let Some(s) = &session
            && (s.is_empty()
                || s.len() > 128
                || s.starts_with('-')
                || s.chars().any(char::is_control))
        {
            bail!("--session needs the name of a session of herdr; herdr session list shows them");
        }
        Ok(Herdr { session })
    }

    /// The name of the session that is asked, unless it is the default one. In a pane of herdr that is
    /// the pane's own.
    pub fn session(&self) -> Option<String> {
        self.session
            .clone()
            .or_else(|| std::env::var("HERDR_SESSION").ok())
            .map(|s| line(&s, 128))
            .filter(|s| !s.is_empty() && s != "default")
    }

    pub fn snapshot(&self) -> std::result::Result<Value, Trouble> {
        self.ask(&["api", "snapshot"])
    }

    /// Whether this entry of `session list` is the session that is asked here.
    fn is_own(&self, s: &Value) -> bool {
        let get = |k: &str| s.get(k).and_then(Value::as_str);
        match (&self.session, std::env::var("HERDR_SOCKET_PATH")) {
            (Some(n), _) => get("name") == Some(n),
            (None, Ok(p)) if !p.is_empty() => get("socket_path") == Some(&p),
            _ => s.get("default").and_then(Value::as_bool) == Some(true),
        }
    }

    /// What the running sessions of herdr have, with or without the one that is asked here.
    pub fn running(&self, own: bool) -> std::result::Result<Vec<Herd>, Trouble> {
        let list = Herdr { session: None }.ask(&["session", "list", "--json"])?;
        let all = list.get("sessions").and_then(Value::as_array);
        let all = all
            .filter(|a| a.len() <= MAX_SESSIONS)
            .ok_or_else(|| Trouble::Other("herdr did not name its sessions".to_string()))?;
        let mut herds = Vec::new();
        for s in all {
            if s.get("running").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            if !own && self.is_own(s) {
                continue;
            }
            let name = s.get("name").and_then(Value::as_str).map(String::from);
            let read = Herdr::new(name).map(|h| h.snapshot());
            match read.unwrap_or_else(|e| Err(Trouble::Other(e.to_string()))) {
                Ok(v) => herds.push(
                    Herd::read(&v, &mut |_| None).map_err(|e| Trouble::Other(e.to_string()))?,
                ),
                // It ended just now.
                Err(Trouble::Off(_)) => {}
                Err(t) => return Err(t),
            }
        }
        Ok(herds)
    }

    /// How the tab of this pane is divided.
    pub fn layout(&self, pane: &str) -> Option<Value> {
        self.ask(&["pane", "layout", "--pane", pane])
            .ok()?
            .get("layout")
            .cloned()
    }

    pub fn front(&self, pane: &str) -> Front {
        match self.ask(&["pane", "process-info", "--pane", pane]) {
            Ok(v) => front(&v),
            Err(_) => Front::Unknown,
        }
    }

    /// The `result` of an answer, or all of it when it has none.
    fn ask(&self, args: &[&str]) -> std::result::Result<Value, Trouble> {
        let mut c = lb_common::program::command("herdr");
        if let Some(s) = &self.session {
            c.args(["--session", s]);
        }
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = c.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Trouble::Missing,
            _ => Trouble::Other(format!("herdr cannot be started: {e}")),
        })?;
        let (ok, out, err) = finish(child, PATIENCE)?;
        answer(ok, &out, &err)
    }
}

/// Reads what the program prints until it ends: `(success, stdout, stderr)`.
fn finish(
    mut child: Child,
    patience: Duration,
) -> std::result::Result<(bool, Vec<u8>, Vec<u8>), Trouble> {
    let until = Instant::now() + patience;
    let (tx, rx) = mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    for (i, pipe) in pipes.into_iter().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(p) = pipe {
                let _ = p.take(MAX_BYTES as u64 + 1).read_to_end(&mut buf);
            }
            let _ = tx.send((i, buf));
        });
    }
    let mut got = [None, None];
    let mut trouble = None;
    while trouble.is_none() && got.iter().any(Option::is_none) {
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok((_, buf)) if buf.len() > MAX_BYTES => {
                trouble = Some("herdr's answer has no end".to_string());
            }
            Ok((i, buf)) => got[i] = Some(buf),
            Err(_) => trouble = Some("herdr did not answer in time".to_string()),
        }
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if trouble.is_none() && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(2));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let [out, err] = got;
    match (trouble, status) {
        (Some(t), _) => Err(Trouble::Other(t)),
        (None, None) => Err(Trouble::Other("herdr did not answer in time".to_string())),
        (None, Some(s)) => Ok((
            s.success(),
            out.unwrap_or_default(),
            err.unwrap_or_default(),
        )),
    }
}

/// herdr writes errors as JSON too.
fn answer(ok: bool, out: &[u8], err: &[u8]) -> std::result::Result<Value, Trouble> {
    let parsed = |b: &[u8]| {
        serde_json::from_slice::<Value>(b)
            .ok()
            .filter(Value::is_object)
    };
    for v in [parsed(err), parsed(out)].into_iter().flatten() {
        if let Some(t) = error_of(&v) {
            return Err(t);
        }
    }
    if ok && let Some(mut v) = parsed(out) {
        return Ok(match v.get_mut("result") {
            Some(r) => r.take(),
            None => v,
        });
    }
    let said = String::from_utf8_lossy(if err.is_empty() { out } else { err });
    let said = line(&said, 200);
    Err(Trouble::Other(if said.is_empty() {
        "herdr gave no answer".to_string()
    } else {
        format!("herdr said: {said}")
    }))
}

/// herdr's own error in an answer, also in one that was saved to a file.
fn error_of(v: &Value) -> Option<Trouble> {
    let e = v.get("error")?;
    let code = e.get("code").and_then(Value::as_str).unwrap_or_default();
    let said = line(
        e.get("message").and_then(Value::as_str).unwrap_or(code),
        300,
    );
    Some(match code {
        "server_not_running" => Trouble::Off(said),
        _ => Trouble::Other(format!("herdr said: {said}")),
    })
}

/// From the answer to `pane process-info`. Only the name of the program is looked at.
fn front(v: &Value) -> Front {
    let info = v.get("process_info").unwrap_or(&Value::Null);
    let all = info.get("foreground_processes").and_then(Value::as_array);
    let Some(all) = all.filter(|a| !a.is_empty()) else {
        return Front::Unknown;
    };
    let pid = |p: &Value| p.get("pid").and_then(Value::as_u64);
    let leader = info
        .get("foreground_process_group_id")
        .and_then(Value::as_u64);
    let p = all
        .iter()
        .find(|p| leader.is_some() && pid(p) == leader)
        .unwrap_or(&all[0]);
    let name = line(p.get("name").and_then(Value::as_str).unwrap_or(""), 256);
    // A program can change its title, and what follows the first word may be an argument.
    let name = name.split(' ').next().unwrap_or_default();
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name.trim_start_matches('-').chars().take(32).collect();
    let shell = info.get("shell_pid").and_then(Value::as_u64);
    match name.trim_end_matches(".exe") {
        "" => Front::Unknown,
        // This very command, typed in a pane of herdr.
        "lb" => Front::Shell,
        n if is_shell(n) && (shell.is_none() || pid(p) == shell) => Front::Shell,
        n => Front::Program(n.to_string()),
    }
}

fn is_shell(name: &str) -> bool {
    matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "mksh"
            | "csh"
            | "tcsh"
            | "nu"
            | "elvish"
            | "xonsh"
            | "pwsh"
            | "powershell"
            | "cmd"
    )
}

// ------------------------------------------------------------------ reading

/// One line of text from herdr, without control characters.
pub fn line(s: &str, max: usize) -> String {
    let s = text::clean(s);
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let s: String = s.chars().take(max).collect();
    s.trim_end().to_string()
}

fn name(v: &Value, max: usize) -> Option<String> {
    let s = line(v.get("label")?.as_str()?, max);
    (!s.is_empty()).then_some(s)
}

/// An id of herdr, which goes back to it as an argument.
fn id(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?;
    let ok = s.len() <= MAX_ID
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":_-.".contains(&b));
    ok.then(|| s.to_string())
}

fn path_ok(s: &str) -> bool {
    s.len() <= MAX_PATH && Path::new(s).is_absolute() && !s.chars().any(char::is_control)
}

fn folder(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?;
    path_ok(s).then(|| s.to_string())
}

/// `Err` when there is one that cannot be used.
fn talk(v: &Value) -> std::result::Result<Option<Talk>, ()> {
    let Some(s) = v.get("agent_session").filter(|s| !s.is_null()) else {
        return Ok(None);
    };
    let get = |k: &str| s.get(k).and_then(Value::as_str).ok_or(());
    let (agent, kind, value) = (get("agent")?, get("kind")?, get("value")?);
    let ok = match kind {
        // It is shown and typed, so it has to be what it looks like.
        "path" => path_ok(value) && text::clean(value) == value,
        "id" => {
            value.len() <= MAX_TALK
                && value.starts_with(|c: char| c.is_ascii_alphanumeric())
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
        }
        _ => false,
    };
    if !ok {
        return Err(());
    }
    Ok(Some(Talk {
        agent: line(agent, 32),
        value: value.to_string(),
        path: kind == "path",
    }))
}

pub fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The snapshot in an answer of herdr, in its `result`, or by itself.
fn snapshot_in(v: &Value) -> Option<&Value> {
    ["/result/snapshot", "/snapshot", ""]
        .iter()
        .filter_map(|p| v.pointer(p))
        .find(|s| {
            ["workspaces", "tabs", "panes"]
                .iter()
                .all(|k| s.get(k).is_some_and(Value::is_array))
        })
}

impl Herd {
    /// From an answer to `herdr api snapshot`. `ask` gives a pane's layout when the snapshot has
    /// none for its tab.
    pub fn read(v: &Value, ask: &mut dyn FnMut(&str) -> Option<Value>) -> Result<Herd> {
        let Some(s) = snapshot_in(v) else {
            if let Some(Trouble::Off(said) | Trouble::Other(said)) = error_of(v) {
                bail!("this is an error of herdr, not a snapshot ({said}); see herdr status");
            }
            let protocol = v
                .pointer("/snapshot/protocol")
                .or_else(|| v.pointer("/result/snapshot/protocol"))
                .and_then(Value::as_u64)
                .filter(|p| *p != PROTOCOL);
            match protocol {
                Some(p) => bail!(
                    "herdr's protocol {p} is not known here ({PROTOCOL} is) and its answer cannot \
                     be read; update Ladybird, then try again"
                ),
                None => bail!(
                    "this is no snapshot of herdr; make one with `herdr api snapshot > FILE`, then \
                     try again with --from FILE"
                ),
            }
        };
        let mut notes = Vec::new();
        let mut herd = Herd {
            version: line(s.get("version").and_then(Value::as_str).unwrap_or(""), 32),
            protocol: s.get("protocol").and_then(Value::as_u64).unwrap_or(0),
            focus: id(s, "focused_tab_id"),
            ..Herd::default()
        };
        for what in ["workspaces", "tabs", "panes", "layouts"] {
            if list(s, what).len() > MAX_ITEMS {
                bail!(
                    "the snapshot has more than {MAX_ITEMS} {what}, which no herdr has; make a new \
                     one with `herdr api snapshot > FILE`, then try again"
                );
            }
        }
        let mut layouts: HashMap<String, &Value> = HashMap::new();
        for l in list(s, "layouts") {
            if let Some(t) = id(l, "tab_id") {
                layouts.entry(t).or_insert(l);
            }
        }
        let mut panes = panes_by_tab(s, &mut notes);
        let mut tabs: HashMap<String, Vec<Tab>> = HashMap::new();
        for t in list(s, "tabs") {
            let (Some(tab), Some(space)) = (id(t, "tab_id"), id(t, "workspace_id")) else {
                notes.push("a tab without a usable id was left out".to_string());
                continue;
            };
            let Some(mut inside) = panes.remove(&tab) else {
                notes.push(format!("tab {tab} has no panes and was left out"));
                continue;
            };
            if inside.len() > MAX_TAB_PANES {
                notes.push(format!(
                    "tab {tab} has {} panes; the first {MAX_TAB_PANES} are taken",
                    inside.len()
                ));
                inside.truncate(MAX_TAB_PANES);
            }
            let number = t.get("number").and_then(Value::as_u64).unwrap_or(0);
            let said = layouts.get(&tab).and_then(|l| shape(l, &inside));
            // A single pane needs none.
            let said = match said {
                None if inside.len() > 1 => ask(&inside[0].id).and_then(|l| shape(&l, &inside)),
                said => said,
            };
            let divided = said.is_some() || inside.len() == 1;
            let (tree, active, zoomed) = said.unwrap_or_else(|| (Tree::even(&inside), None, false));
            tabs.entry(space).or_default().push(Tab {
                name: name(t, 256).filter(|n| *n != number.to_string()),
                id: tab,
                number,
                panes: inside,
                tree,
                divided,
                active,
                zoomed,
            });
        }
        if !panes.is_empty() {
            let n = panes.values().map(Vec::len).sum();
            notes.push(stray(n, "pane", "tab"));
        }
        let mut seen = HashSet::new();
        for w in list(s, "workspaces") {
            let Some(space) = id(w, "workspace_id").filter(|i| seen.insert(i.clone())) else {
                notes.push("a workspace without an id of its own was left out".to_string());
                continue;
            };
            let Some(mine) = tabs.remove(&space) else {
                notes.push(format!("workspace {space} has no tabs and was left out"));
                continue;
            };
            herd.spaces.push(Space {
                name: name(w, 128).unwrap_or_else(|| name_of_folder(&mine, &space)),
                active: id(w, "active_tab_id"),
                id: space,
                tabs: mine,
            });
        }
        if !tabs.is_empty() {
            let n = tabs.values().map(Vec::len).sum();
            notes.push(stray(n, "tab", "workspace"));
        }
        let mut once = HashSet::new();
        notes.retain(|n| once.insert(n.clone()));
        if notes.len() > MAX_NOTES {
            let more = notes.len() - MAX_NOTES;
            notes.truncate(MAX_NOTES);
            notes.push(format!("and {more} more like these"));
        }
        herd.notes = notes;
        Ok(herd)
    }

    pub fn panes(&self) -> impl Iterator<Item = &Pane> {
        self.spaces
            .iter()
            .flat_map(|s| &s.tabs)
            .flat_map(|t| &t.panes)
    }
}

fn stray(n: usize, what: &str, whole: &str) -> String {
    match n {
        1 => format!("1 {what} belongs to no {whole} and was left out"),
        n => format!("{n} {what}s belong to no {whole} and were left out"),
    }
}

fn panes_by_tab(s: &Value, notes: &mut Vec<String>) -> HashMap<String, Vec<Pane>> {
    let mut out: HashMap<String, Vec<Pane>> = HashMap::new();
    let mut seen = HashSet::new();
    for p in list(s, "panes") {
        let (Some(pane), Some(tab)) = (id(p, "pane_id"), id(p, "tab_id")) else {
            notes.push("a pane without a usable id was left out".to_string());
            continue;
        };
        if !seen.insert(pane.clone()) {
            notes.push(format!(
                "pane {pane} is there twice; the first one is taken"
            ));
            continue;
        }
        let talk = talk(p).unwrap_or_else(|()| {
            notes.push(format!(
                "the conversation herdr names for pane {pane} is no id and no path; it was left out"
            ));
            None
        });
        let shell = folder(p, "cwd");
        if shell.is_none() && p.get("cwd").is_some_and(|c| !c.is_null()) {
            notes.push(format!(
                "the folder herdr names for pane {pane} is no full path; it was left out"
            ));
        }
        out.entry(tab).or_default().push(Pane {
            id: pane,
            name: name(p, 64),
            folder: shell,
            front_folder: folder(p, "foreground_cwd"),
            agent: p
                .get("agent")
                .and_then(Value::as_str)
                .map(|a| line(a, 32))
                .filter(|a| !a.is_empty()),
            talk,
        });
    }
    out
}

/// A workspace without a name is called like its folder, as in herdr.
fn name_of_folder(tabs: &[Tab], id: &str) -> String {
    tabs.iter()
        .flat_map(|t| &t.panes)
        .find_map(|p| Path::new(p.folder.as_ref()?).file_name())
        .map(|n| line(&n.to_string_lossy(), 128))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.to_string())
}

// ------------------------------------------------------------------ how a tab is divided

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl Rect {
    fn read(v: Option<&Value>) -> Option<Rect> {
        let v = v?;
        let n = |k: &str| {
            v.get(k)
                .and_then(Value::as_i64)
                .filter(|n| (0..=1_000_000).contains(n))
        };
        Some(Rect {
            x: n("x")?,
            y: n("y")?,
            w: n("width")?,
            h: n("height")?,
        })
    }

    /// The smallest one around both.
    fn around(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }

    fn before(self, o: Rect, across: bool) -> bool {
        if across {
            self.x + self.w <= o.x
        } else {
            self.y + self.h <= o.y
        }
    }
}

struct Cut {
    id: String,
    across: bool,
    /// Share of the first half.
    first: f64,
    rect: Option<Rect>,
}

type Shape = (Tree, Option<String>, bool);

/// `(tree, active pane, zoomed)` from a layout of herdr, if it is about exactly these panes.
fn shape(l: &Value, panes: &[Pane]) -> Option<Shape> {
    let listed: Vec<(String, Option<Rect>)> = list(l, "panes")
        .iter()
        .take(MAX_TAB_PANES + 1)
        .map(|p| Some((id(p, "pane_id")?, Rect::read(p.get("rect")))))
        .collect::<Option<_>>()?;
    let there: HashSet<&str> = panes.iter().map(|p| p.id.as_str()).collect();
    let said: HashSet<&str> = listed.iter().map(|(p, _)| p.as_str()).collect();
    if there != said || listed.len() != there.len() {
        return None;
    }
    let cuts: Vec<Cut> = list(l, "splits")
        .iter()
        .take(MAX_TAB_PANES)
        .filter_map(|s| {
            Some(Cut {
                id: id(s, "id")?,
                across: match s.get("direction")?.as_str()? {
                    "right" => true,
                    "down" => false,
                    _ => return None,
                },
                first: s
                    .get("ratio")?
                    .as_f64()
                    .filter(|r| r.is_finite())?
                    .clamp(0.01, 0.99),
                rect: Rect::read(s.get("rect")),
            })
        })
        .collect();
    let tree = by_names(&cuts, &listed)
        .or_else(|| {
            let all: Option<Vec<(&str, Rect)>> = listed
                .iter()
                .map(|(p, r)| Some((p.as_str(), (*r)?)))
                .collect();
            by_places(&all?, &cuts)
        })
        .filter(|t| t.usable(0))?;
    Some((
        tree,
        id(l, "focused_pane_id"),
        l.get("zoomed").and_then(Value::as_bool).unwrap_or(false),
    ))
}

/// The name of a split says where it is: `split_3_01` is the second half (1) of the first half (0).
/// The panes come in the order of that tree. This also works in a window so small that the panes
/// have no size. `None` if the names are different, or the places of the panes contradict them.
fn by_names(cuts: &[Cut], panes: &[(String, Option<Rect>)]) -> Option<Tree> {
    let mut at: HashMap<&str, &Cut> = HashMap::new();
    for c in cuts {
        let way = c.id.strip_prefix("split_")?.split_once('_')?.1;
        let way = if way == "root" { "" } else { way };
        if !way.bytes().all(|b| matches!(b, b'0' | b'1')) || at.insert(way, c).is_some() {
            return None;
        }
    }
    if panes.len() != cuts.len() + 1 {
        return None;
    }
    let mut left = panes.iter();
    let tree = walk(&mut String::new(), &at, &mut left)?.0;
    left.next().is_none().then_some(tree)
}

fn walk(
    way: &mut String,
    at: &HashMap<&str, &Cut>,
    left: &mut std::slice::Iter<(String, Option<Rect>)>,
) -> Option<(Tree, Option<Rect>)> {
    let Some(c) = at.get(way.as_str()) else {
        let (pane, rect) = left.next()?;
        return Some((Tree::Pane(pane.clone()), *rect));
    };
    let mut half = |n: char| {
        way.push(n);
        let t = walk(way, at, left);
        way.pop();
        t
    };
    let (a, ra) = half('0')?;
    let (b, rb) = half('1')?;
    let rect = match (ra, rb) {
        (Some(ra), Some(rb)) if ra.before(rb, c.across) => Some(ra.around(rb)),
        (Some(_), Some(_)) => return None,
        _ => None,
    };
    Some((Tree::two(c.across, c.first, a, b), rect))
}

/// From the places of the panes: a line that crosses no pane, again and again. A split herdr names
/// for the same place says how it was meant.
fn by_places(panes: &[(&str, Rect)], cuts: &[Cut]) -> Option<Tree> {
    if let [(one, _)] = panes {
        return Some(Tree::Pane((*one).to_string()));
    }
    if panes.iter().any(|(_, r)| r.w == 0 || r.h == 0) {
        return None;
    }
    let all = panes.iter().map(|(_, r)| *r).reduce(Rect::around)?;
    let named = cuts.iter().find(|c| c.rect == Some(all));
    let axes: &[bool] = match named {
        Some(c) if c.across => &[true],
        Some(_) => &[false],
        None => &[true, false],
    };
    for &across in axes {
        let (from, size) = if across {
            (all.x, all.w)
        } else {
            (all.y, all.h)
        };
        let start = |r: &Rect| if across { r.x } else { r.y };
        let share = |at: i64| (at - from) as f64 / size as f64;
        let mut lines: Vec<i64> = panes.iter().map(|(_, r)| start(r)).collect();
        lines.sort_unstable();
        lines.dedup();
        lines.retain(|&at| {
            at > from
                && panes.iter().all(|(_, r)| {
                    let end = start(r) + if across { r.w } else { r.h };
                    end <= at || start(r) >= at
                })
        });
        let wanted = named.map(|c| c.first);
        let best = match wanted {
            Some(w) => lines
                .into_iter()
                .min_by(|a, b| (share(*a) - w).abs().total_cmp(&(share(*b) - w).abs())),
            None => lines.into_iter().next(),
        };
        let Some(at) = best else { continue };
        let (a, b): (Vec<_>, Vec<_>) = panes.iter().partition(|(_, r)| start(r) < at);
        return Some(Tree::two(
            across,
            wanted.unwrap_or_else(|| share(at)),
            by_places(&a, cuts)?,
            by_places(&b, cuts)?,
        ));
    }
    None
}

#[cfg(test)]
#[path = "herdr_tests.rs"]
mod tests;
