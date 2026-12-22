//! The Lua runtime: builds a [`Config`] from init.lua and runs actions / handlers on its own
//! thread, calling back into the server through [`Host`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
#[derive(Default)]
struct Builder {
    keymap: Vec<Binding>,
    modes: std::collections::BTreeMap<String, Vec<Binding>>,
    actions: Vec<ActionInfo>,
    theme: Option<String>,
    font_family: Option<String>,
    font_size: Option<f32>,
    settings: serde_json::Map<String, Value>,
    resume_rules: Vec<(String, Vec<String>)>,
    handlers: Vec<String>,
    anon: u32,
}

/// Shared between the Lua callbacks and the runtime.
struct Shared {
    builder: Mutex<Builder>,
    host: Arc<dyn Host>,
    conn: Mutex<Option<u64>>,
    /// Watchdog deadline in ms since `epoch` (0 = none).
    deadline: AtomicU64,
    epoch: Instant,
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
                            let family = opt_str(&f, "family")?;
                            let size: Option<f32> = f.get("size")?;
                            if let Some(s) = size
                                && !(4.0..=96.0).contains(&s)
                            {
                                return Err(lua_err(format!("font.size {s} out of range (4..96)")));
                            }
                            sh.with_builder(|b| {
                                if family.is_some() {
                                    b.font_family = family;
                                }
                                if size.is_some() {
                                    b.font_size = size;
                                }
                            });
                        } else {
                            return Err(lua_err(
                                "font must be a table { family = ..., size = ... }",
                            ));
                        }
                    }
                    _ => {
                        let jv = to_json(lua, v)?;
                        sh.with_builder(|b| b.settings.insert(k, jv));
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

    lua.globals().set("ladybird", lb)?;

    // require() of sibling files.
    let package: Table = lua.globals().get("package")?;
    let h = home.to_string_lossy();
    package.set(
        "path",
        format!("{h}/?.lua;{h}/?/init.lua;{h}/lua/?.lua;{h}/lua/?/init.lua"),
    )?;
    package.set("cpath", "")?;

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

/// Build a fresh Lua state and evaluate init.lua. Returns the state (for actions) even when
/// init.lua failed (then only the defaults and whatever ran before the error are in effect).
fn build(home: &Path, host: Arc<dyn Host>, platform: Platform) -> (State, Config, Option<String>) {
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
    });
    let mut error = None;
    if let Err(e) = install_api(&lua, &shared, home, platform) {
        error = Some(format!("internal: {}", format_error(&e)));
    }
    let path = home.join("init.lua");
    if error.is_none() {
        match std::fs::read_to_string(&path) {
            Ok(src) => {
                shared.set_budget(Some(LOAD_BUDGET));
                let r = lua.load(src).set_name("@init.lua").exec();
                shared.set_budget(None);
                if let Err(e) = r {
                    error = Some(format_error(&e));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => error = Some(format!("init.lua: {e}")),
        }
    }
    let config = finish(&shared, platform);
    (State { lua, shared }, config, error)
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
        }
        if let Some(f) = b.font_family.take() {
            c.font.family = f;
        }
        if let Some(s) = b.font_size.take() {
            c.font.size = s;
        }
        for (k, v) in std::mem::take(&mut b.settings) {
            c.settings.insert(k, v);
        }
        c.resume_rules = std::mem::take(&mut b.resume_rules);
        c.handlers = std::mem::take(&mut b.handlers);
    });
    // Warnings: bindings to unknown actions.
    let known = |a: &str| c.actions.iter().any(|x| x.name == a) || a.starts_with("lua.bind.");
    let mut warnings = Vec::new();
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
    let (_state, config, err) = build(home, Arc::new(NullHost), Platform::current());
    (config, err)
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
}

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
                let (state, config, err) = build(&home, host.clone(), platform);
                set_handlers(&handlers2, &config);
                let _ = init_tx.send((config, err));
                lua_thread(rx, state, home, host, platform, handlers2);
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
    mut state: State,
    home: PathBuf,
    host: Arc<dyn Host>,
    platform: Platform,
    handlers: Arc<Mutex<Vec<String>>>,
) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Reload { reply } => {
                let (new_state, config, err) = build(&home, host.clone(), platform);
                if err.is_none() {
                    state = new_state;
                } else {
                    // Keep the old state's actions if the new file is broken, but report it.
                }
                set_handlers(&handlers, &config);
                let _ = reply.send((config, err));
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
            .set_name("@script.lua")
            .eval()
            .map_err(|e| format_error(&e))?;
        match ret.into_iter().next() {
            Some(v) => to_json(lua, v).map_err(|e| format_error(&e)),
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
