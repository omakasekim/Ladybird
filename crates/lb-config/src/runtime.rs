//! The Lua runtime: builds a [`Config`] from init.lua and runs actions / handlers on its own
//! thread, calling back into the server through [`Host`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lb_proto::{ActionInfo, Binding};
use mlua::serde::SerializeOptions;
use mlua::{Function, LuaSerdeExt, MultiValue, Table, Value as LV, VmState};
use serde_json::{Value, json};

use crate::{Config, Platform, keys};

/// What Lua can ask the server to do. Implemented by `ladybirdd`.
///
/// Called on the Lua thread and allowed to block (e.g. `ui.pick` waits for the client's
/// `ui.respond`). `conn` is the connection that started the action, if any.
///
/// Methods used: `run`, `pane.input`, `pane.capture`, `notify`, `state.get`, `ui.pick`
/// (`{title, items, timeout_s}` → string or null), `ui.input` (`{title, placeholder,
/// timeout_s}` → string or null), `config.error` (`{message}`: a Lua error in a handler, for
/// logs / a toast), plus anything a script passes to `ladybird.call(method, params)`.
pub trait Host: Send + Sync + 'static {
    fn call(&self, conn: Option<u64>, method: &str, params: Value) -> Result<Value, String>;
}

/// A host that refuses everything (used by [`Config::load`]).
pub struct NullHost;

impl Host for NullHost {
    fn call(&self, _conn: Option<u64>, method: &str, _params: Value) -> Result<Value, String> {
        Err(format!(
            "ladybird.{method} is not available here (no server)"
        ))
    }
}

const LOAD_BUDGET: Duration = Duration::from_secs(5);
const CALL_BUDGET: Duration = Duration::from_secs(30);
const UI_TIMEOUT_S: u64 = 120;

/// Collected while init.lua runs.
#[derive(Clone, Default)]
struct Builder {
    keymap: Vec<Binding>,
    modes: std::collections::BTreeMap<String, Vec<Binding>>,
    actions: Vec<ActionInfo>,
    theme: Option<String>,
    font_family: Option<String>,
    font_size: Option<f32>,
    settings: serde_json::Map<String, Value>,
    resume_rules: Vec<(String, Vec<String>)>,
    layouts: std::collections::BTreeMap<String, crate::layout::LayoutSpec>,
    handlers: Vec<String>,
    anon: u32,
    /// Mistakes that would otherwise do nothing in silence.
    warnings: Vec<String>,
}

/// Shared between the Lua callbacks and the runtime.
struct Shared {
    builder: Mutex<Builder>,
    host: Arc<dyn Host>,
    conn: Mutex<Option<u64>>,
    /// Watchdog deadline in ms since `epoch` (0 = none).
    deadline: AtomicU64,
    epoch: Instant,
    /// `ladybird.after` / `every` timers (see timers.rs).
    timers: Arc<Mutex<crate::timers::Queue>>,
    /// Set once init.lua has been evaluated (`ladybird.reload()` is refused before that).
    loaded: Arc<AtomicBool>,
}

impl Shared {
    fn set_budget(&self, d: Option<Duration>) {
        let v = d.map_or(0, |d| (self.epoch.elapsed() + d).as_millis() as u64);
        self.deadline.store(v, Ordering::Relaxed);
    }

    /// Host call with the watchdog paused.
    fn host_call(&self, method: &str, params: Value) -> Result<Value, String> {
        let saved = self.deadline.swap(0, Ordering::Relaxed);
        let conn = self.conn.lock().map(|c| *c).unwrap_or(None);
        let r = self.host.call(conn, method, params);
        if saved != 0 {
            self.set_budget(Some(CALL_BUDGET));
        }
        r
    }

    fn with_builder<R>(&self, f: impl FnOnce(&mut Builder) -> R) -> R {
        let mut g = match self.builder.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        f(&mut g)
    }
}

fn lua_err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

fn to_json(lua: &mlua::Lua, v: LV) -> mlua::Result<Value> {
    match v {
        LV::Nil => Ok(Value::Null),
        // Empty tables become {} (objects) rather than [].
        LV::Table(ref t) if t.is_empty() => Ok(json!({})),
        v => lua.from_value(v),
    }
}

fn to_lua(lua: &mlua::Lua, v: &Value) -> mlua::Result<LV> {
    lua.to_value_with(
        v,
        SerializeOptions::new()
            .serialize_none_to_null(false)
            .serialize_unit_to_null(false),
    )
}

/// Format an mlua error for users: "init.lua:12: message" without the Rust/Lua traceback noise.
pub(crate) fn format_error(e: &mlua::Error) -> String {
    let mut cur = e;
    loop {
        match cur {
            mlua::Error::CallbackError { cause, .. } => cur = cause,
            mlua::Error::WithContext { cause, .. } => cur = cause,
            _ => break,
        }
    }
    let s = match cur {
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::RuntimeError(m) => m.clone(),
        other => other.to_string(),
    };
    let s = s
        .split("\nstack traceback:")
        .next()
        .unwrap_or(&s)
        .trim()
        .to_owned();
    // Errors raised inside callbacks lose the Lua position; the outer error still has it.
    if !s.contains(".lua:")
        && let Some(pos) = e.to_string().lines().find(|l| l.contains(".lua:"))
    {
        let pos = pos.trim();
        if let Some(idx) = pos.find(".lua:") {
            let start = pos[..idx].rfind([' ', '[', '"']).map_or(0, |i| i + 1);
            let tail = &pos[idx + 5..];
            let num: String = tail.chars().take_while(char::is_ascii_digit).collect();
            if !num.is_empty() {
                return format!("{}.lua:{num}: {s}", &pos[start..idx]);
            }
        }
    }
    s
}

/// Set `k`. Tables whose keys are settings of their own (`ai`, `attention`, `history`) keep the
/// keys the new table does not mention, so the Settings panel turning on `ai.enabled` does not
/// drop init.lua's `ai.model`.
fn set_merged(settings: &mut serde_json::Map<String, Value>, k: String, v: Value) {
    if lb_common::settings::TABLES.contains(&k.as_str())
        && let (Some(Value::Object(old)), Value::Object(new)) = (settings.get_mut(&k), &v)
    {
        for (key, val) in new {
            old.insert(key.clone(), val.clone());
        }
        return;
    }
    settings.insert(k, v);
}

fn opt_str(t: &Table, k: &str) -> mlua::Result<Option<String>> {
    t.get::<Option<String>>(k)
}

fn binding_from(keys_s: &str, action: String, args: Value) -> mlua::Result<Binding> {
    let keys = keys::normalize(keys_s).map_err(lua_err)?;
    Ok(Binding { keys, action, args })
}

/// Install the `ladybird` global table.
fn install_api(
    lua: &mlua::Lua,
    shared: &Arc<Shared>,
    home: &Path,
    platform: Platform,
) -> mlua::Result<()> {
    let lb = lua.create_table()?;
    lua.set_named_registry_value("lb_actions", lua.create_table()?)?;
    lua.set_named_registry_value("lb_handlers", lua.create_table()?)?;

    lb.set(
        "platform",
        if platform == Platform::Mac {
            "macos"
        } else {
            "linux"
        },
    )?;
    lb.set("home", home.to_string_lossy().into_owned())?;
    lb.set("version", lb_proto::VERSION)?;

    // set { theme =, font = { family, size }, <setting> = ... }
    let sh = shared.clone();
    lb.set(
        "set",
        lua.create_function(move |lua, t: Table| {
            for pair in t.pairs::<String, LV>() {
                let (k, v) = pair?;
                match k.as_str() {
                    "theme" => {
                        let name: String = lua.from_value(v)?;
                        sh.with_builder(|b| b.theme = Some(name));
                    }
                    "font" => {
                        if let LV::Table(f) = v {
                            unknown_keys(
                                &sh,
                                &f,
                                "font",
                                &["family", "size", "fallback", "ligatures", "features", "weight"],
                            );
                            let family = opt_str(&f, "family")?;
                            let size: Option<f32> = f.get("size")?;
                            if let Some(s) = size
                                && !(4.0..=96.0).contains(&s)
                            {
                                return Err(lua_err(format!("font.size {s} out of range (4..96)")));
                            }
                            let fallback_v: LV = f.get("fallback")?;
                            let fallback = match fallback_v {
                                LV::Nil => None,
                                LV::Table(t) if t.is_empty() => Some(Value::Array(Vec::new())),
                                other => {
                                    let list: Vec<String> = lua.from_value(other)?;
                                    Some(json!(list))
                                }
                            };
                            let ligatures: Option<bool> = f.get("ligatures")?;
                            let features_v: LV = f.get("features")?;
                            let features = match features_v {
                                LV::Nil => None,
                                LV::Table(t) if t.is_empty() => Some(Value::Array(Vec::new())),
                                other => {
                                    let list: Vec<String> = lua.from_value(other)?;
                                    Some(json!(list))
                                }
                            };
                            let weight: Option<f64> = f.get("weight")?;
                            if let Some(w) = weight
                                && !(100.0..=1000.0).contains(&w)
                            {
                                return Err(lua_err(format!(
                                    "font.weight {w} out of range (100..1000)"
                                )));
                            }
                            sh.with_builder(|b| {
                                if family.is_some() {
                                    b.font_family = family;
                                }
                                if size.is_some() {
                                    b.font_size = size;
                                }
                                if let Some(fb) = fallback {
                                    b.settings.insert("font_fallback".into(), fb);
                                }
                                if let Some(lig) = ligatures {
                                    b.settings.insert("font_ligatures".into(), Value::Bool(lig));
                                }
                                if let Some(fe) = features {
                                    b.settings.insert("font_features".into(), fe);
                                }
                                if let Some(w) = weight {
                                    b.settings.insert("font_weight".into(), json!(w));
                                }
                            });
                        } else {
                            return Err(lua_err(
                                "font must be a table { family = ..., size = ..., fallback = ..., ligatures = ..., features = ..., weight = ... }",
                            ));
                        }
                    }
                    // text = { bidi = "implicit" | "off" } (docs/bidi.md).
                    "text" => {
                        let LV::Table(tt) = v else {
                            return Err(lua_err("text must be a table { bidi = ... }"));
                        };
                        unknown_keys(&sh, &tt, "text", &["bidi"]);
                        let bidi = opt_str(&tt, "bidi")?;
                        if let Some(b) = &bidi
                            && !matches!(b.as_str(), "implicit" | "off")
                        {
                            return Err(lua_err(format!(
                                "text.bidi \"{b}\" is not one of \"implicit\", \"off\""
                            )));
                        }
                        if let Some(b) = bidi {
                            sh.with_builder(|bl| bl.settings.insert("text_bidi".into(), json!(b)));
                        }
                    }
                    // graphics = { max_mb = 512, animation = "focused" | "always" | "off" }
                    // (graphics2; docs/graphics.md).
                    "graphics" => {
                        let LV::Table(gt) = v else {
                            return Err(lua_err(
                                "graphics must be a table { max_mb = ..., animation = ... }",
                            ));
                        };
                        unknown_keys(&sh, &gt, "graphics", &["max_mb", "animation"]);
                        let max_mb: Option<f64> = gt.get("max_mb")?;
                        if let Some(m) = max_mb
                            && !(0.0..=65536.0).contains(&m)
                        {
                            return Err(lua_err(format!(
                                "graphics.max_mb {m} out of range (0..65536)"
                            )));
                        }
                        let anim = opt_str(&gt, "animation")?;
                        if let Some(a) = &anim
                            && !matches!(a.as_str(), "focused" | "always" | "off")
                        {
                            return Err(lua_err(format!(
                                "graphics.animation \"{a}\" is not one of \"focused\", \"always\", \"off\""
                            )));
                        }
                        sh.with_builder(|bl| {
                            if let Some(m) = max_mb {
                                bl.settings.insert("graphics_max_mb".into(), json!(m));
                            }
                            if let Some(a) = anim {
                                bl.settings.insert("graphics_animation".into(), json!(a));
                            }
                        });
                    }
                    // `["font.size"] = 20`: nothing reads a dotted key here.
                    _ if k.contains('.') => {
                        let (table, key) = k.split_once('.').unwrap_or((&k, ""));
                        let hint = format!(
                            "setting \"{k}\" is ignored: write {table} = {{ {key} = ... }}"
                        );
                        sh.with_builder(|b| b.warnings.push(hint));
                    }
                    _ => {
                        let jv = to_json(lua, v)?;
                        sh.with_builder(|b| set_merged(&mut b.settings, k, jv));
                    }
                }
            }
            Ok(())
        })?,
    )?;

    // bind(keys, action | function, args?)
    let sh = shared.clone();
    lb.set(
        "bind",
        lua.create_function(move |lua, (keys_s, target, args): (String, LV, LV)| {
            let action = match target {
                LV::String(s) => s.to_str()?.to_owned(),
                LV::Function(f) => {
                    let name = sh.with_builder(|b| {
                        b.anon += 1;
                        format!("lua.bind.{}", b.anon)
                    });
                    let actions: Table = lua.named_registry_value("lb_actions")?;
                    actions.set(name.as_str(), f)?;
                    name
                }
                _ => {
                    return Err(lua_err(
                        "bind(keys, action): action must be a name or a function",
                    ));
                }
            };
            let b = binding_from(&keys_s, action, to_json(lua, args)?)?;
            sh.with_builder(|bl| {
                bl.keymap.retain(|x| x.keys != b.keys);
                bl.keymap.push(b);
            });
            Ok(())
        })?,
    )?;

    let sh = shared.clone();
    lb.set(
        "unbind",
        lua.create_function(move |_, keys_s: String| {
            let k = keys::normalize(&keys_s).map_err(lua_err)?;
            sh.with_builder(|b| b.keymap.retain(|x| x.keys != k));
            Ok(())
        })?,
    )?;

    // mode(name, { { keys, action, args? }, ... })
    let sh = shared.clone();
    lb.set(
        "mode",
        lua.create_function(move |lua, (name, list): (String, Table)| {
            let mut out = Vec::new();
            for item in list.sequence_values::<Table>() {
                let item = item?;
                let k: String = item.get(1)?;
                let a: String = item.get(2)?;
                let args: LV = item.get(3)?;
                out.push(binding_from(&k, a, to_json(lua, args)?)?);
            }
            sh.with_builder(|b| b.modes.insert(name, out));
            Ok(())
        })?,
    )?;

    // action(name, description, fn)
    let sh = shared.clone();
    lb.set(
        "action",
        lua.create_function(move |lua, (name, desc, f): (String, String, Function)| {
            if crate::is_builtin(&name) {
                return Err(lua_err(format!(
                    "action \"{name}\" is built in; pick another name"
                )));
            }
            let actions: Table = lua.named_registry_value("lb_actions")?;
            actions.set(name.as_str(), f)?;
            sh.with_builder(|b| {
                b.actions.retain(|a| a.name != name);
                b.actions.push(ActionInfo {
                    name,
                    description: desc,
                });
            });
            Ok(())
        })?,
    )?;

    // on(event, fn)
    let sh = shared.clone();
    lb.set(
        "on",
        lua.create_function(move |lua, (kind, f): (String, Function)| {
            let handlers: Table = lua.named_registry_value("lb_handlers")?;
            let list: Table = match handlers.get::<Option<Table>>(kind.as_str())? {
                Some(t) => t,
                None => {
                    let t = lua.create_table()?;
                    handlers.set(kind.as_str(), &t)?;
                    t
                }
            };
            list.push(f)?;
            sh.with_builder(|b| {
                if !crate::reference::EVENTS.contains(&kind.as_str()) {
                    b.warnings.push(format!(
                        "ladybird.on(\"{kind}\"): the server has no such event"
                    ));
                }
                if !b.handlers.contains(&kind) {
                    b.handlers.push(kind);
                }
            });
            Ok(())
        })?,
    )?;

    // resume_rule(program, { argv... })
    let sh = shared.clone();
    lb.set(
        "resume_rule",
        lua.create_function(move |lua, (prog, cmd): (String, LV)| {
            let argv: Vec<String> = match cmd {
                LV::String(s) => lb_term_split(&s.to_str()?),
                v => lua.from_value(v)?,
            };
            if argv.is_empty() {
                return Err(lua_err("resume_rule: empty command"));
            }
            sh.with_builder(|b| b.resume_rules.push((prog, argv)));
            Ok(())
        })?,
    )?;

    // layout(name, spec): a declarative workspace (layout.rs, docs/sessions.md).
    let sh = shared.clone();
    lb.set(
        "layout",
        lua.create_function(move |lua, (name, spec): (String, LV)| {
            if !crate::layout::valid_name(&name) {
                return Err(lua_err(format!(
                    "layout: bad name {name:?} (1-64 of A-Z a-z 0-9 . _ -)"
                )));
            }
            let v = to_json(lua, spec)?;
            let spec = crate::layout::LayoutSpec::parse(&v)
                .map_err(|e| lua_err(format!("layout {name:?}: {e}")))?;
            sh.with_builder(|b| b.layouts.insert(name, spec));
            Ok(())
        })?,
    )?;

    // Host calls.
    let call = |shared: &Arc<Shared>, method: &'static str| {
        let sh = shared.clone();
        move |lua: &mlua::Lua, params: Value| -> mlua::Result<LV> {
            let r = sh.host_call(method, params).map_err(lua_err)?;
            to_lua(lua, &r)
        }
    };
    let f = call(shared, "run");
    lb.set(
        "run",
        lua.create_function(move |lua, p: LV| {
            let params = match p {
                LV::String(s) => json!({ "command": s.to_str()?.to_owned() }),
                v => to_json(lua, v)?,
            };
            f(lua, params)
        })?,
    )?;
    let f = call(shared, "pane.input");
    lb.set(
        "send",
        lua.create_function(move |lua, (target, text): (String, String)| {
            f(lua, json!({ "target": target, "data": text })).map(|_| ())
        })?,
    )?;
    let f = call(shared, "pane.capture");
    lb.set(
        "capture",
        lua.create_function(move |lua, (target, opts): (String, LV)| {
            let mut params = match to_json(lua, opts)? {
                Value::Object(m) => m,
                _ => serde_json::Map::new(),
            };
            params.insert("target".into(), json!(target));
            let r = f(lua, Value::Object(params))?;
            match r {
                LV::Table(t) => Ok(t.get::<LV>("text")?),
                other => Ok(other),
            }
        })?,
    )?;
    let f = call(shared, "notify");
    lb.set(
        "notify",
        lua.create_function(move |lua, p: LV| {
            let params = match p {
                LV::String(s) => json!({ "title": "Ladybird", "body": s.to_str()?.to_owned() }),
                v => to_json(lua, v)?,
            };
            f(lua, params).map(|_| ())
        })?,
    )?;
    let f = call(shared, "state.get");
    lb.set(
        "state",
        lua.create_function(move |lua, ()| f(lua, Value::Null))?,
    )?;
    let sh = shared.clone();
    lb.set(
        "call",
        lua.create_function(move |lua, (method, params): (String, LV)| {
            let r = sh
                .host_call(&method, to_json(lua, params)?)
                .map_err(lua_err)?;
            to_lua(lua, &r)
        })?,
    )?;

    // ui.pick / ui.input (block on the Lua thread only).
    let ui = lua.create_table()?;
    let sh = shared.clone();
    ui.set(
        "pick",
        lua.create_function(move |lua, t: Table| {
            let title = opt_str(&t, "title")?.unwrap_or_default();
            let items: Vec<String> = t.get::<Option<Vec<String>>>("items")?.unwrap_or_default();
            if items.is_empty() {
                return Ok(LV::Nil);
            }
            let timeout: u64 = t.get::<Option<u64>>("timeout")?.unwrap_or(UI_TIMEOUT_S);
            let r = sh
                .host_call(
                    "ui.pick",
                    json!({ "title": title, "items": items, "timeout_s": timeout }),
                )
                .map_err(lua_err)?;
            match r {
                Value::String(s) => Ok(LV::String(lua.create_string(&s)?)),
                Value::Number(n) => {
                    // An index answer is mapped back to the item.
                    let i = n.as_u64().unwrap_or(u64::MAX) as usize;
                    match items.get(i) {
                        Some(s) => Ok(LV::String(lua.create_string(s)?)),
                        None => Ok(LV::Nil),
                    }
                }
                _ => Ok(LV::Nil),
            }
        })?,
    )?;
    let sh = shared.clone();
    ui.set(
        "input",
        lua.create_function(move |lua, t: Table| {
            let title = opt_str(&t, "title")?.unwrap_or_default();
            let placeholder = opt_str(&t, "placeholder")?.unwrap_or_default();
            let timeout: u64 = t.get::<Option<u64>>("timeout")?.unwrap_or(UI_TIMEOUT_S);
            let r = sh
                .host_call(
                    "ui.input",
                    json!({ "title": title, "placeholder": placeholder, "timeout_s": timeout }),
                )
                .map_err(lua_err)?;
            match r {
                Value::String(s) => Ok(LV::String(lua.create_string(&s)?)),
                _ => Ok(LV::Nil),
            }
        })?,
    )?;
    lb.set("ui", ui)?;

    // Recipe library, project-file trust, timers (recipes.rs, trust.rs, timers.rs).
    crate::recipes::install(lua, &lb, home)?;
    crate::timers::install(
        lua,
        &lb,
        shared.timers.clone(),
        shared.host.clone(),
        shared.loaded.clone(),
    )?;

    lua.globals().set("ladybird", lb)?;

    // require() of sibling files.
    let package: Table = lua.globals().get("package")?;
    let h = home.to_string_lossy();
    package.set(
        "path",
        format!("{h}/?.lua;{h}/?/init.lua;{h}/lua/?.lua;{h}/lua/?/init.lua"),
    )?;
    package.set("cpath", "")?;
    // Text chunks only: crafted Lua bytecode can break the VM's memory safety
    // (docs/SECURITY.md, "Lua"). `...` keeps an omitted `env` omitted.
    lua.load(
        "local l, lf = load, loadfile\n\
         load = function(c, n, _, ...) return l(c, n, 't', ...) end\n\
         loadfile = function(f, _, ...) return lf(f, 't', ...) end\n\
         dofile = function(f) return assert(lf(f, 't'))() end",
    )
    .set_name("=sandbox")
    .set_mode(mlua::chunk::ChunkMode::Text)
    .exec()?;

    // Watchdog.
    let sh = shared.clone();
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(20_000),
        move |_lua, _dbg| {
            let d = sh.deadline.load(Ordering::Relaxed);
            if d != 0 && sh.epoch.elapsed().as_millis() as u64 > d {
                return Err(lua_err("timed out (Lua code ran too long)"));
            }
            Ok(VmState::Continue)
        },
    )?;
    Ok(())
}

fn lb_term_split(s: &str) -> Vec<String> {
    // Minimal shell-word split (quotes and backslashes), no dependency on lb-term.
    let mut words = Vec::new();
    let mut cur = String::new();
    let (mut sq, mut dq, mut in_word) = (false, false, false);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\'' if !dq => {
                sq = !sq;
                in_word = true;
            }
            '"' if !sq => {
                dq = !dq;
                in_word = true;
            }
            '\\' if !sq => {
                if let Some(n) = it.next() {
                    cur.push(n);
                }
                in_word = true;
            }
            c if c.is_whitespace() && !sq && !dq => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    words
}

/// One loaded Lua state plus the config it produced.
struct State {
    lua: mlua::Lua,
    shared: Arc<Shared>,
}

/// Build a fresh Lua state and evaluate init.lua, then settings.lua (overrides). Returns the
/// state (for actions) even when a file failed; an error in settings.lua never discards init.lua's
/// config, and errors from both files are joined with `"; "`.
fn build(
    home: &Path,
    host: Arc<dyn Host>,
    platform: Platform,
    last_good: Option<&Builder>,
) -> Built {
    let (state, config, errors, init) = build_with_errors(home, host, platform, last_good);
    Built {
        state,
        config,
        error: (!errors.is_empty()).then(|| errors.join("; ")),
        init,
    }
}

/// What [`build`] made.
struct Built {
    state: State,
    config: Config,
    error: Option<String>,
    /// What init.lua set, when all of it ran.
    init: Option<Builder>,
}

/// `last_good`: what init.lua set the last time it loaded. While the file is broken (a save in
/// the middle of an edit), that stays in effect, with settings.lua still applied on top.
fn build_with_errors(
    home: &Path,
    host: Arc<dyn Host>,
    platform: Platform,
    last_good: Option<&Builder>,
) -> (State, Config, Vec<String>, Option<Builder>) {
    let lua = mlua::Lua::new();
    let shared = Arc::new(Shared {
        builder: Mutex::new(Builder {
            keymap: crate::default_keymap(platform),
            ..Builder::default()
        }),
        host,
        conn: Mutex::new(None),
        deadline: AtomicU64::new(0),
        epoch: Instant::now(),
        timers: Arc::default(),
        loaded: Arc::new(AtomicBool::new(false)),
    });
    let mut errors = Vec::new();
    let ready = start_programs(&lua).and_then(|()| install_api(&lua, &shared, home, platform));
    if let Err(e) = ready {
        errors.push(format!("internal: {}", format_error(&e)));
    }
    let mut init = None;
    if errors.is_empty() {
        eval_config_file(&lua, &shared, home, "init.lua", &mut errors);
        if errors.is_empty() {
            init = Some(shared.with_builder(|b| b.clone()));
        } else if let Some(good) = last_good {
            shared.with_builder(|b| b.clone_from(good));
        }
        eval_config_file(&lua, &shared, home, "settings.lua", &mut errors);
    }
    shared.loaded.store(true, Ordering::Relaxed);
    let mut config = finish(&shared, platform);
    config.overrides = crate::overrides::keys(&crate::overrides::read(home));
    (State { lua, shared }, config, errors, init)
}

/// Programs that a script starts hear the signals that ask them to end, although the thread of the scripts may
/// not (`lb_common::child`).
fn start_programs(lua: &mlua::Lua) -> mlua::Result<()> {
    for (lib, name) in [("os", "execute"), ("io", "popen")] {
        let lib: Table = lua.globals().get(lib)?;
        let start: mlua::Function = lib.get(name)?;
        let f = lua.create_function(move |_, args: mlua::MultiValue| {
            let _hears = lb_common::child::hears_signals();
            start.call::<mlua::MultiValue>(args)
        })?;
        lib.set(name, f)?;
    }
    Ok(())
}

fn eval_config_file(
    lua: &mlua::Lua,
    shared: &Shared,
    home: &Path,
    filename: &str,
    errors: &mut Vec<String>,
) {
    let path = home.join(filename);
    match std::fs::read_to_string(&path) {
        Ok(src) => {
            let chunk_name = format!("@{filename}");
            shared.set_budget(Some(LOAD_BUDGET));
            let r = lua
                .load(src)
                .set_name(chunk_name)
                .set_mode(mlua::chunk::ChunkMode::Text)
                .exec();
            shared.set_budget(None);
            if let Err(e) = r {
                let msg = format_error(&e);
                let prefix = format!("{filename}:");
                if msg.starts_with(&prefix) {
                    errors.push(msg);
                } else {
                    errors.push(format!("{filename}: {msg}"));
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => errors.push(format!("{filename}: {e}")),
    }
}

/// Warn about keys of the settings table `name` that nothing reads (`font = { wieght = 3 }`).
fn unknown_keys(sh: &Shared, t: &Table, name: &str, known: &[&str]) {
    for (k, _) in t.pairs::<String, LV>().flatten() {
        if !known.contains(&k.as_str()) {
            sh.with_builder(|b| b.warnings.push(format!("unknown setting \"{name}.{k}\"")));
        }
    }
}

fn finish(shared: &Shared, platform: Platform) -> Config {
    let mut c = Config::defaults(platform);
    shared.with_builder(|b| {
        // The builder started from the default keymap; bind/unbind edited it in order.
        c.keymap = std::mem::take(&mut b.keymap);
        for (name, list) in std::mem::take(&mut b.modes) {
            c.modes.insert(name, list);
        }
        c.actions.append(&mut b.actions);
        if let Some(t) = b.theme.take() {
            c.theme = t;
            // Whoever chose a theme sees it in light and dark, unless they ask for both.
            c.settings
                .insert("follow_system_appearance".into(), json!(false));
        }
        if let Some(f) = b.font_family.take() {
            c.font.family = f;
        }
        if let Some(s) = b.font_size.take() {
            c.font.size = s;
        }
        for (k, v) in std::mem::take(&mut b.settings) {
            set_merged(&mut c.settings, k, v);
        }
        c.resume_rules = std::mem::take(&mut b.resume_rules);
        c.layouts = std::mem::take(&mut b.layouts);
        c.handlers = std::mem::take(&mut b.handlers);
    });
    // Warnings: bindings to unknown actions.
    let known = |a: &str| c.actions.iter().any(|x| x.name == a) || a.starts_with("lua.bind.");
    let mut warnings = shared.with_builder(|b| std::mem::take(&mut b.warnings));
    for b in c.keymap.iter().chain(c.modes.values().flatten()) {
        if !known(&b.action) {
            warnings.push(format!(
                "binding {} → unknown action \"{}\"",
                b.keys, b.action
            ));
        }
    }
    c.warnings = warnings;
    c
}

/// See [`Config::load`].
pub(crate) fn load_once(home: &Path) -> (Config, Option<String>) {
    let b = build(home, Arc::new(NullHost), Platform::current(), None);
    (b.config, b.error)
}

/// Evaluate `init.lua` and `settings.lua`, keeping each file's error separate.
pub(crate) fn load_once_errors(home: &Path) -> (Config, Vec<String>) {
    let (_state, config, errs, _) =
        build_with_errors(home, Arc::new(NullHost), Platform::current(), None);
    (config, errs)
}

/// Runtime factory: `Lua::spawn(home, host)`.
pub struct Lua;

enum Cmd {
    Action {
        name: String,
        args: Value,
        context: Value,
        conn: Option<u64>,
        reply: Sender<Result<Value, String>>,
    },
    Exec {
        code: String,
        conn: Option<u64>,
        reply: Sender<Result<Value, String>>,
    },
    Emit {
        event: String,
        data: Value,
    },
    Reload {
        reply: Sender<(Config, Option<String>)>,
    },
    Pause {
        here: Sender<()>,
        go_on: Receiver<()>,
    },
}

/// The Lua thread at rest, until this is dropped ([`LuaHandle::pause`]).
pub struct Paused(#[expect(dead_code, reason = "the thread waits for its end")] Sender<()>);

/// Handle to the Lua thread. Cheap to clone; every method is non-blocking except `reload`.
#[derive(Clone)]
pub struct LuaHandle {
    tx: Sender<Cmd>,
    handlers: Arc<Mutex<Vec<String>>>,
}

impl Lua {
    /// Start the Lua thread, load init.lua and return the handle, the config and any load error.
    pub fn spawn(home: &Path, host: Arc<dyn Host>) -> (LuaHandle, Config, Option<String>) {
        Lua::spawn_for(home, host, Platform::current())
    }

    pub fn spawn_for(
        home: &Path,
        host: Arc<dyn Host>,
        platform: Platform,
    ) -> (LuaHandle, Config, Option<String>) {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let (init_tx, init_rx) = mpsc::channel::<(Config, Option<String>)>();
        let home: PathBuf = home.to_path_buf();
        let handlers = Arc::new(Mutex::new(Vec::new()));
        let handlers2 = handlers.clone();
        let spawned = std::thread::Builder::new()
            .name("ladybird-lua".into())
            .spawn(move || {
                let b = build(&home, host.clone(), platform, None);
                set_handlers(&handlers2, &b.config);
                let _ = init_tx.send((b.config, b.error));
                lua_thread(rx, (b.state, b.init), home, host, platform, handlers2);
            });
        let fallback = || {
            (
                Config::defaults(platform),
                Some("could not start the Lua thread".to_owned()),
            )
        };
        let (config, err) = match spawned {
            Ok(_) => init_rx.recv().unwrap_or_else(|_| fallback()),
            Err(_) => fallback(),
        };
        (LuaHandle { tx, handlers }, config, err)
    }
}

fn set_handlers(h: &Mutex<Vec<String>>, c: &Config) {
    if let Ok(mut g) = h.lock() {
        g.clone_from(&c.handlers);
    }
}

fn lua_thread(
    rx: Receiver<Cmd>,
    (mut state, mut last_good): (State, Option<Builder>),
    home: PathBuf,
    host: Arc<dyn Host>,
    platform: Platform,
    handlers: Arc<Mutex<Vec<String>>>,
) {
    loop {
        // Due timers first, so a steady stream of commands cannot starve them.
        run_timers(&state, &host);
        let wait = state
            .shared
            .timers
            .lock()
            .ok()
            .and_then(|q| q.next_wait(Instant::now()));
        let cmd = match wait {
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
            Some(d) => match rx.recv_timeout(d) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };
        match cmd {
            Cmd::Reload { reply } => {
                let b = build(&home, host.clone(), platform, last_good.as_ref());
                // With a broken init.lua the old state stays: its actions and handlers are the
                // ones in `last_good`.
                if b.init.is_some() || last_good.is_none() {
                    state = b.state;
                }
                if b.init.is_some() {
                    last_good = b.init;
                }
                set_handlers(&handlers, &b.config);
                let _ = reply.send((b.config, b.error));
            }
            Cmd::Pause { here, go_on } => {
                // Nobody waits for it any more: `go_on` has ended too.
                let _ = here.send(());
                let _ = go_on.recv();
            }
            Cmd::Action {
                name,
                args,
                context,
                conn,
                reply,
            } => {
                let r = run_action(&state, &name, args, context, conn);
                let _ = reply.send(r);
            }
            Cmd::Exec { code, conn, reply } => {
                let r = exec(&state, &code, conn);
                let _ = reply.send(r);
            }
            Cmd::Emit { event, data } => {
                if let Err(e) = emit(&state, &event, data) {
                    let _ = host.call(
                        None,
                        "config.error",
                        json!({ "message": format!("on(\"{event}\"): {e}") }),
                    );
                }
            }
        }
    }
}

/// Run the callbacks of due `ladybird.after` / `every` timers.
fn run_timers(state: &State, host: &Arc<dyn Host>) {
    let due = match state.shared.timers.lock() {
        Ok(mut q) => q.take_due(Instant::now()),
        Err(_) => return,
    };
    if due.is_empty() {
        return;
    }
    let lua = &state.lua;
    let Ok(reg) = lua.named_registry_value::<Table>(crate::timers::REGISTRY) else {
        return;
    };
    for (id, once) in due {
        let f: Option<Function> = reg.get(id).ok().flatten();
        if once {
            let _ = reg.set(id, LV::Nil);
        }
        let Some(f) = f else { continue };
        let r = with_call(state, None, || {
            f.call::<()>(()).map_err(|e| format_error(&e))
        });
        if let Err(e) = r {
            let _ = host.call(
                None,
                "config.error",
                json!({ "message": format!("timer: {e}") }),
            );
        }
    }
}

fn with_call<R>(state: &State, conn: Option<u64>, f: impl FnOnce() -> R) -> R {
    if let Ok(mut c) = state.shared.conn.lock() {
        *c = conn;
    }
    state.shared.set_budget(Some(CALL_BUDGET));
    let r = f();
    state.shared.set_budget(None);
    if let Ok(mut c) = state.shared.conn.lock() {
        *c = None;
    }
    r
}

fn run_action(
    state: &State,
    name: &str,
    args: Value,
    context: Value,
    conn: Option<u64>,
) -> Result<Value, String> {
    let lua = &state.lua;
    let actions: Table = lua
        .named_registry_value("lb_actions")
        .map_err(|e| format_error(&e))?;
    let f: Option<Function> = actions.get(name).map_err(|e| format_error(&e))?;
    let Some(f) = f else {
        return Err(format!("unknown action \"{name}\""));
    };
    with_call(state, conn, || {
        let mut ctx = match context {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        ctx.insert("args".into(), args.clone());
        let ctx_lua = to_lua(lua, &Value::Object(ctx)).map_err(|e| format_error(&e))?;
        let args_lua = to_lua(lua, &args).map_err(|e| format_error(&e))?;
        let ret: LV = f.call((ctx_lua, args_lua)).map_err(|e| format_error(&e))?;
        to_json(lua, ret).map_err(|e| format_error(&e))
    })
}

fn exec(state: &State, code: &str, conn: Option<u64>) -> Result<Value, String> {
    let lua = &state.lua;
    with_call(state, conn, || {
        let ret: MultiValue = lua
            .load(code)
            .set_mode(mlua::chunk::ChunkMode::Text)
            .set_name("@script.lua")
            .eval()
            .map_err(|e| format_error(&e))?;
        match ret.into_iter().next() {
            // A value JSON can't hold (e.g. `lb do` of `require("recipes.x").setup {}`, which
            // returns the module with its functions) is reported by type, not as an error: the
            // script already ran.
            Some(v) => {
                let kind = v.type_name();
                Ok(to_json(lua, v).unwrap_or_else(|_| json!(format!("<{kind}>"))))
            }
            None => Ok(Value::Null),
        }
    })
}

fn emit(state: &State, event: &str, data: Value) -> Result<(), String> {
    let lua = &state.lua;
    let handlers: Table = lua
        .named_registry_value("lb_handlers")
        .map_err(|e| format_error(&e))?;
    let mut fns = Vec::new();
    for key in [event, "*"] {
        if let Some(list) = handlers
            .get::<Option<Table>>(key)
            .map_err(|e| format_error(&e))?
        {
            for f in list.sequence_values::<Function>() {
                fns.push(f.map_err(|e| format_error(&e))?);
            }
        }
    }
    if fns.is_empty() {
        return Ok(());
    }
    let mut ev = match data {
        Value::Object(m) => m,
        other => {
            let mut m = serde_json::Map::new();
            m.insert("data".into(), other);
            m
        }
    };
    ev.insert("event".into(), json!(event));
    with_call(state, None, || {
        let v = to_lua(lua, &Value::Object(ev)).map_err(|e| format_error(&e))?;
        let mut first_err = None;
        for f in fns {
            if let Err(e) = f.call::<()>(v.clone()) {
                first_err.get_or_insert(format_error(&e));
            }
        }
        first_err.map_or(Ok(()), Err)
    })
}

impl LuaHandle {
    /// Run a Lua action. The result (or error text) is sent to `reply` when it finishes; the
    /// action may block on `ui.pick`, so never wait for it on an async thread.
    pub fn run_action(
        &self,
        name: &str,
        args: Value,
        context: Value,
        conn: Option<u64>,
        reply: Sender<Result<Value, String>>,
    ) {
        let cmd = Cmd::Action {
            name: name.to_owned(),
            args,
            context,
            conn,
            reply: reply.clone(),
        };
        if self.tx.send(cmd).is_err() {
            let _ = reply.send(Err("Lua thread is not running".into()));
        }
    }

    /// Evaluate a chunk of Lua (`lb do script.lua`) with the same API.
    pub fn exec(&self, code: String, conn: Option<u64>, reply: Sender<Result<Value, String>>) {
        if self
            .tx
            .send(Cmd::Exec {
                code,
                conn,
                reply: reply.clone(),
            })
            .is_err()
        {
            let _ = reply.send(Err("Lua thread is not running".into()));
        }
    }

    /// Deliver an event to `on` handlers. Cheap no-op when nobody listens for `event`.
    pub fn emit(&self, event: &str, data: Value) {
        if !self.wants(event) {
            return;
        }
        let _ = self.tx.send(Cmd::Emit {
            event: event.to_owned(),
            data,
        });
    }

    /// Whether any `on` handler is registered for `event` (or `*`).
    pub fn wants(&self, event: &str) -> bool {
        self.handlers
            .lock()
            .map(|h| h.iter().any(|k| k == event || k == "*"))
            .unwrap_or(false)
    }

    /// Stop once everything asked for so far is done, and do nothing until the result is dropped, not
    /// even timers. `None` when a script runs for longer than `within`, or waits for the user.
    pub fn pause(&self, within: Duration) -> Option<Paused> {
        let (here, stopped) = mpsc::channel();
        let (keep, go_on) = mpsc::channel();
        self.tx.send(Cmd::Pause { here, go_on }).ok()?;
        stopped.recv_timeout(within).ok()?;
        Some(Paused(keep))
    }

    /// Re-read init.lua (blocking, up to 10 s; call from a blocking context). On a load error the
    /// previous actions stay active and the error is returned.
    pub fn reload(&self) -> (Config, Option<String>) {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Cmd::Reload { reply: tx }).is_err() {
            return (Config::default(), Some("Lua thread is not running".into()));
        }
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(r) => r,
            Err(_) => (
                Config::default(),
                Some("config reload timed out (Lua busy)".into()),
            ),
        }
    }
}
