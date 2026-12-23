//! Declarative workspace layouts (v0.6, docs/sessions.md).
//!
//! One shape for both sources: `ladybird.layout(name, spec)` in `init.lua`, and the JSON files
//! `lb layout save` writes to `$LADYBIRD_HOME/layouts/<name>.json`. Pure data and validation;
//! the server builds sessions from it.
//!
//! ```lua
//! ladybird.layout("dev", {
//!   cwd = "~/src/app",
//!   tabs = {
//!     { title = "code", layout = { split = "row", ratios = { 0.6, 0.4 }, children = {
//!       { title = "editor", command = "nvim ." },
//!       { label = "tests", command = "cargo test", run = false },
//!     } } },
//!     { title = "logs", layout = { command = { "tail", "-f", "log/dev.log" }, restore = "rerun" } },
//!   },
//! })
//! ```

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Saved-file format marker and the newest version this build reads and writes.
pub const FILE_FORMAT: &str = "ladybird-layout";
pub const FILE_VERSION: u64 = 1;

pub const MAX_TABS: usize = 64;
pub const MAX_PANES: usize = 256;
const MAX_DEPTH: usize = 16;
const MAX_STR: usize = 4096;
const MAX_ENV: usize = 256;

/// What a pane does when ladybirdd restarts (crash, `lb kill-server`, reboot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Restore {
    /// The default: a shell in the pane's last cwd (agents with a resume command resume).
    #[default]
    Shell,
    /// Run the pane's command again.
    Rerun,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Command {
    /// A command line (plain words run directly, shell syntax through `$SHELL -lc`).
    Line(String),
    Argv(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// None: the default shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Command>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Start `command` when the layout is loaded (default true). When false the pane starts a
    /// shell and shows the command as a dim hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<bool>,
    #[serde(default, skip_serializing_if = "is_default_restore")]
    pub restore: Restore,
    /// How an agent resumes (like OSC 7711 `resume=`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
    /// Set by `lb layout save` when secrets were cut out of `command`: never run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
}

fn is_default_restore(r: &Restore) -> bool {
    *r == Restore::Shell
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitKind {
    /// Side by side.
    Row,
    /// Stacked.
    Column,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SplitSpec {
    pub split: SplitKind,
    /// One per child, normalised to sum 1 (equal when absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratios: Option<Vec<f32>>,
    pub children: Vec<NodeSpec>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NodeSpec {
    Split(SplitSpec),
    Pane(PaneSpec),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// None: one shell pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<NodeSpec>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub focus: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutSpec {
    /// Session name (default: the layout's name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    pub tabs: Vec<TabSpec>,
}

/// Is `name` usable as a layout name (and file name)? 1-64 of `A-Za-z0-9._-`, not starting
/// with `.`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl LayoutSpec {
    /// Parse and validate (unknown keys are errors, with their path).
    pub fn parse(v: &Value) -> Result<LayoutSpec, String> {
        let o = obj(v, "layout")?;
        known(o, "layout", &["session", "cwd", "env", "tabs"])?;
        let tabs_v = match o.get("tabs") {
            Some(Value::Array(a)) => a.as_slice(),
            // `{}` is how an empty Lua table arrives.
            Some(Value::Object(m)) if m.is_empty() => &[],
            Some(_) => return Err("layout.tabs: expected a list of tabs".into()),
            None => return Err("layout: missing `tabs`".into()),
        };
        if tabs_v.is_empty() {
            return Err("layout.tabs: at least one tab".into());
        }
        if tabs_v.len() > MAX_TABS {
            return Err(format!("layout.tabs: more than {MAX_TABS} tabs"));
        }
        let mut panes = 0usize;
        let mut tabs = Vec::with_capacity(tabs_v.len());
        for (i, t) in tabs_v.iter().enumerate() {
            let path = format!("tabs[{i}]");
            let to = obj(t, &path)?;
            known(to, &path, &["title", "cwd", "env", "layout", "focus"])?;
            let layout = match to.get("layout") {
                None | Some(Value::Null) => None,
                Some(n) => Some(node(n, &format!("{path}.layout"), 0, &mut panes)?),
            };
            if layout.is_none() {
                panes += 1;
            }
            tabs.push(TabSpec {
                title: string(to, "title", &path)?,
                cwd: string(to, "cwd", &path)?,
                env: env(to, &path)?,
                layout,
                focus: boolean(to, "focus", &path)?.unwrap_or(false),
            });
        }
        if panes > MAX_PANES {
            return Err(format!("layout: more than {MAX_PANES} panes"));
        }
        Ok(LayoutSpec {
            session: string(o, "session", "layout")?,
            cwd: string(o, "cwd", "layout")?,
            env: env(o, "layout")?,
            tabs,
        })
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Number of panes.
    pub fn pane_count(&self) -> usize {
        self.tabs
            .iter()
            .map(|t| t.layout.as_ref().map_or(1, NodeSpec::pane_count))
            .sum()
    }

    /// The pane at `path` (`[tab, child, child, ...]`), as numbered by [`NodeSpec::walk`].
    pub fn pane_at(&self, path: &[usize]) -> Option<&PaneSpec> {
        let (&t, rest) = path.split_first()?;
        let mut n = self.tabs.get(t)?.layout.as_ref()?;
        for &i in rest {
            match n {
                NodeSpec::Split(s) => n = s.children.get(i)?,
                NodeSpec::Pane(_) => return None,
            }
        }
        match n {
            NodeSpec::Pane(p) => Some(p),
            NodeSpec::Split(_) => None,
        }
    }

    /// Environment for the pane at `path`: layout, then tab, then pane entries.
    pub fn env_at(&self, path: &[usize]) -> Vec<(String, String)> {
        let mut env = self.env.clone();
        if let Some(t) = path.first().and_then(|&t| self.tabs.get(t)) {
            env.extend(t.env.clone());
        }
        if let Some(p) = self.pane_at(path) {
            env.extend(p.env.clone());
        }
        env.into_iter().collect()
    }
}

impl NodeSpec {
    pub fn pane_count(&self) -> usize {
        match self {
            NodeSpec::Pane(_) => 1,
            NodeSpec::Split(s) => s.children.iter().map(NodeSpec::pane_count).sum(),
        }
    }
}

impl SplitSpec {
    /// Ratios normalised to sum 1, one per child (equal when absent or unusable).
    pub fn normalized_ratios(&self) -> Vec<f32> {
        let n = self.children.len().max(1);
        let equal = vec![1.0 / n as f32; n];
        let Some(r) = &self.ratios else {
            return equal;
        };
        if r.len() != n || r.iter().any(|x| !x.is_finite() || *x <= 0.0) {
            return equal;
        }
        let sum: f32 = r.iter().sum();
        r.iter().map(|x| x / sum).collect()
    }
}

fn node(v: &Value, path: &str, depth: usize, panes: &mut usize) -> Result<NodeSpec, String> {
    if depth > MAX_DEPTH {
        return Err(format!("{path}: nested deeper than {MAX_DEPTH}"));
    }
    let o = obj(v, path)?;
    if o.contains_key("split") || o.contains_key("children") {
        known(o, path, &["split", "ratios", "children"])?;
        let split = match o.get("split").and_then(Value::as_str) {
            Some("row") => SplitKind::Row,
            Some("column") => SplitKind::Column,
            _ => return Err(format!("{path}.split: expected \"row\" or \"column\"")),
        };
        let kids = match o.get("children") {
            Some(Value::Array(a)) if !a.is_empty() => a,
            _ => return Err(format!("{path}.children: expected a non-empty list")),
        };
        let mut children = Vec::with_capacity(kids.len());
        for (i, c) in kids.iter().enumerate() {
            children.push(node(c, &format!("{path}.children[{i}]"), depth + 1, panes)?);
        }
        let ratios = match o.get("ratios") {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => {
                let r: Option<Vec<f32>> = a.iter().map(|x| x.as_f64().map(|f| f as f32)).collect();
                match r {
                    Some(r)
                        if r.len() == children.len()
                            && r.iter().all(|x| x.is_finite() && *x > 0.0) =>
                    {
                        Some(r)
                    }
                    _ => {
                        return Err(format!(
                            "{path}.ratios: expected {} positive numbers",
                            children.len()
                        ));
                    }
                }
            }
            Some(_) => return Err(format!("{path}.ratios: expected a list of numbers")),
        };
        return Ok(NodeSpec::Split(SplitSpec {
            split,
            ratios,
            children,
        }));
    }
    *panes += 1;
    if *panes > MAX_PANES {
        return Err(format!("layout: more than {MAX_PANES} panes"));
    }
    known(
        o,
        path,
        &[
            "title", "label", "cwd", "command", "env", "run", "restore", "resume", "focus",
            "redacted",
        ],
    )?;
    let command = match o.get("command") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => {
            return Err(format!("{path}.command: empty"));
        }
        Some(Value::String(s)) => Some(Command::Line(clip(s)?)),
        Some(Value::Array(_)) => Some(Command::Argv(argv(o.get("command"), path, "command")?)),
        Some(_) => return Err(format!("{path}.command: expected a string or a list")),
    };
    let restore = match o.get("restore") {
        None | Some(Value::Null) => Restore::Shell,
        Some(Value::String(s)) if s == "shell" => Restore::Shell,
        Some(Value::String(s)) if s == "rerun" => Restore::Rerun,
        Some(_) => return Err(format!("{path}.restore: expected \"shell\" or \"rerun\"")),
    };
    if restore == Restore::Rerun && command.is_none() {
        return Err(format!("{path}.restore: \"rerun\" needs a `command`"));
    }
    let resume = match o.get("resume") {
        None | Some(Value::Null) => None,
        r @ Some(Value::Array(_)) => Some(argv(r, path, "resume")?),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            Some(s.split_whitespace().map(String::from).collect())
        }
        Some(_) => return Err(format!("{path}.resume: expected a list of strings")),
    };
    let label = string(o, "label", path)?;
    if let Some(l) = &label
        && (l.is_empty() || l.len() > 64 || l.chars().any(char::is_control))
    {
        return Err(format!("{path}.label: 1-64 printable characters"));
    }
    Ok(NodeSpec::Pane(PaneSpec {
        title: string(o, "title", path)?,
        label,
        cwd: string(o, "cwd", path)?,
        command,
        env: env(o, path)?,
        run: boolean(o, "run", path)?,
        restore,
        resume,
        focus: boolean(o, "focus", path)?.unwrap_or(false),
        redacted: boolean(o, "redacted", path)?.unwrap_or(false),
    }))
}

fn obj<'a>(v: &'a Value, path: &str) -> Result<&'a Map<String, Value>, String> {
    v.as_object()
        .ok_or_else(|| format!("{path}: expected a table"))
}

fn known(o: &Map<String, Value>, path: &str, keys: &[&str]) -> Result<(), String> {
    match o.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(format!(
            "{path}: unknown key `{k}` (expected one of: {})",
            keys.join(", ")
        )),
        None => Ok(()),
    }
}

fn clip(s: &str) -> Result<String, String> {
    if s.len() > MAX_STR {
        return Err(format!("string longer than {MAX_STR} bytes"));
    }
    if s.contains('\0') {
        return Err("string contains NUL".into());
    }
    Ok(s.to_string())
}

fn string(o: &Map<String, Value>, k: &str, path: &str) -> Result<Option<String>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => clip(s).map(Some).map_err(|e| format!("{path}.{k}: {e}")),
        Some(_) => Err(format!("{path}.{k}: expected a string")),
    }
}

fn boolean(o: &Map<String, Value>, k: &str, path: &str) -> Result<Option<bool>, String> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("{path}.{k}: expected true or false")),
    }
}

fn argv(v: Option<&Value>, path: &str, k: &str) -> Result<Vec<String>, String> {
    let a = v
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{path}.{k}: expected a list of strings"))?;
    let out: Option<Vec<String>> = a.iter().map(|x| x.as_str().map(String::from)).collect();
    match out {
        Some(v) if !v.is_empty() && v.len() <= 1024 => {
            for s in &v {
                clip(s).map_err(|e| format!("{path}.{k}: {e}"))?;
            }
            Ok(v)
        }
        _ => Err(format!("{path}.{k}: expected a non-empty list of strings")),
    }
}

fn env(o: &Map<String, Value>, path: &str) -> Result<BTreeMap<String, String>, String> {
    let m = match o.get("env") {
        None | Some(Value::Null) => return Ok(BTreeMap::new()),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(format!("{path}.env: expected a table of strings")),
    };
    if m.len() > MAX_ENV {
        return Err(format!("{path}.env: more than {MAX_ENV} variables"));
    }
    let mut out = BTreeMap::new();
    for (k, v) in m {
        if k.is_empty() || k.contains(['=', '\0']) {
            return Err(format!("{path}.env: bad variable name {k:?}"));
        }
        let v = match v {
            Value::String(s) => clip(s).map_err(|e| format!("{path}.env.{k}: {e}"))?,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => return Err(format!("{path}.env.{k}: expected a string")),
        };
        out.insert(k.clone(), v);
    }
    Ok(out)
}

/// Resolve a layout cwd: `~` and `~/x` against `home`, relative paths against `base`.
pub fn resolve_cwd(base: Option<&str>, cwd: Option<&str>, home: &str) -> Option<String> {
    let expand = |c: &str| -> String {
        if c == "~" {
            home.to_string()
        } else if let Some(rest) = c.strip_prefix("~/") {
            format!("{}/{rest}", home.trim_end_matches('/'))
        } else {
            c.to_string()
        }
    };
    let base = base.map(expand);
    match cwd.map(expand) {
        Some(c) if c.starts_with('/') => Some(c),
        Some(c) => Some(match &base {
            Some(b) => format!("{}/{c}", b.trim_end_matches('/')),
            None => format!("{}/{c}", home.trim_end_matches('/')),
        }),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dev() -> Value {
        json!({
            "cwd": "~/src/app",
            "env": { "RUST_LOG": "debug" },
            "tabs": [
                { "title": "code", "layout": { "split": "row", "ratios": [3, 1], "children": [
                    { "title": "editor", "command": "nvim ." },
                    { "split": "column", "children": [
                        { "label": "tests", "command": ["cargo", "test"], "run": false },
                        {}
                    ] }
                ] } },
                { "title": "logs", "env": { "A": "1" }, "layout": {
                    "command": "tail -f log", "restore": "rerun", "env": { "B": 2 } } },
                {}
            ]
        })
    }

    #[test]
    fn parses_and_round_trips() {
        let s = LayoutSpec::parse(&dev()).unwrap();
        assert_eq!(s.tabs.len(), 3);
        assert_eq!(s.pane_count(), 5);
        let NodeSpec::Split(sp) = s.tabs[0].layout.as_ref().unwrap() else {
            panic!("split expected")
        };
        assert_eq!(sp.normalized_ratios(), vec![0.75, 0.25]);
        assert_eq!(
            s.pane_at(&[0, 1, 0]).unwrap().label.as_deref(),
            Some("tests")
        );
        assert_eq!(s.pane_at(&[1]).unwrap().restore, Restore::Rerun);
        assert_eq!(
            s.env_at(&[1]),
            vec![
                ("A".into(), "1".into()),
                ("B".into(), "2".into()),
                ("RUST_LOG".into(), "debug".into())
            ]
        );
        let again = LayoutSpec::parse(&s.to_value()).unwrap();
        assert_eq!(again, s);
    }

    #[test]
    fn errors_name_the_path() {
        let bad = |v: Value| LayoutSpec::parse(&v).unwrap_err();
        assert!(bad(json!({ "tabs": [] })).contains("at least one tab"));
        assert!(
            bad(json!({ "tabs": [{ "layout": { "comand": "x" } }] }))
                .contains("tabs[0].layout: unknown key `comand`")
        );
        assert!(
            bad(json!({ "tabs": [{ "layout": { "split": "diag", "children": [{}] } }] }))
                .contains("split")
        );
        assert!(bad(json!({ "tabs": [{ "layout": { "split": "row", "ratios": [1], "children": [{}, {}] } }] }))
            .contains("ratios"));
        assert!(
            bad(json!({ "tabs": [{ "layout": { "restore": "rerun" } }] }))
                .contains("needs a `command`")
        );
        assert!(
            bad(json!({ "tabs": [{ "layout": { "restore": "always", "command": "x" } }] }))
                .contains("restore")
        );
        assert!(bad(json!({ "tabs": [{ "env": { "A=B": "x" } }] })).contains("bad variable"));
        assert!(bad(json!({ "tabs": [{ "layout": { "command": "" } }] })).contains("empty"));
        let mut deep = json!({});
        for _ in 0..20 {
            deep = json!({ "split": "row", "children": [deep] });
        }
        assert!(bad(json!({ "tabs": [{ "layout": deep }] })).contains("deeper"));
        let many: Vec<Value> = (0..300).map(|_| json!({})).collect();
        assert!(
            bad(json!({ "tabs": [{ "layout": { "split": "row", "children": many } }] }))
                .contains("panes")
        );
    }

    #[test]
    fn names_and_cwds() {
        assert!(valid_name("dev"));
        assert!(valid_name("my-app.v2_x"));
        for n in ["", ".hidden", "a/b", "..", "a b", &"x".repeat(65)] {
            assert!(!valid_name(n), "{n:?}");
        }
        let h = "/Users/me";
        assert_eq!(resolve_cwd(None, None, h), None);
        assert_eq!(
            resolve_cwd(Some("~/src"), None, h).as_deref(),
            Some("/Users/me/src")
        );
        assert_eq!(
            resolve_cwd(Some("~/src"), Some("app"), h).as_deref(),
            Some("/Users/me/src/app")
        );
        assert_eq!(
            resolve_cwd(Some("/x"), Some("/y"), h).as_deref(),
            Some("/y")
        );
        assert_eq!(
            resolve_cwd(None, Some("~"), h).as_deref(),
            Some("/Users/me")
        );
        assert_eq!(
            resolve_cwd(None, Some("rel"), h).as_deref(),
            Some("/Users/me/rel")
        );
    }

    #[test]
    fn lua_layouts_load_from_init_lua() {
        let dir = std::env::temp_dir().join(format!("lb-config-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("init.lua"),
            r#"
ladybird.layout("dev", {
  cwd = "~/src",
  env = { RUST_LOG = "debug" },
  tabs = {
    { title = "code", layout = { split = "row", ratios = { 0.6, 0.4 }, children = {
      { title = "editor", command = "nvim ." },
      { label = "tests", command = { "cargo", "test" }, run = false },
    } } },
    { title = "logs", layout = { command = "tail -f x.log", restore = "rerun" } },
    {},
  },
})
"#,
        )
        .unwrap();
        let (c, err) = crate::Config::load(&dir);
        assert_eq!(err, None);
        let d = &c.layouts["dev"];
        assert_eq!(d.pane_count(), 4);
        assert_eq!(d.env_at(&[0, 0]), vec![("RUST_LOG".into(), "debug".into())]);
        assert_eq!(d.pane_at(&[0, 1]).unwrap().run, Some(false));

        std::fs::write(
            dir.join("init.lua"),
            r#"ladybird.layout("bad", { tabs = { { layout = { comand = "x" } } } })"#,
        )
        .unwrap();
        let (c, err) = crate::Config::load(&dir);
        let err = err.unwrap_or_default();
        assert!(err.contains("unknown key `comand`"), "{err}");
        assert!(c.layouts.is_empty());
        std::fs::write(
            dir.join("init.lua"),
            r#"ladybird.layout("../x", { tabs = { {} } })"#,
        )
        .unwrap();
        assert!(
            crate::Config::load(&dir)
                .1
                .unwrap_or_default()
                .contains("bad name")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
