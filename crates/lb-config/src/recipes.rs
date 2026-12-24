//! The recipe library: Lua modules from `examples/recipes/*.lua`, compiled into the binary so
//! `require("recipes.<name>")` works in any init.lua without files on disk.
//!
//! A file at `$LADYBIRD_HOME/recipes/<name>.lua` (or under `lua/`) wins over the embedded copy,
//! so users can fork a recipe by copying it. The embedded searcher runs after the normal Lua path
//! searcher for exactly that reason.
//!
//! Also installs `ladybird.trust` (trust-on-first-use for project files, see [`crate::trust`])
//! and `ladybird.recipes` (the embedded names).

use std::path::{Path, PathBuf};

use mlua::{Function, Table, Value as LV};

use crate::trust;

macro_rules! recipe {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!("../../../examples/recipes/", $name, ".lua")),
        )
    };
}

/// `(name, source)`; `require("recipes.<name>")`.
pub const RECIPES: &[(&str, &str)] = &[
    recipe!("agent-grid"),
    recipe!("review-loop"),
    recipe!("dev-stack"),
    recipe!("git-flow"),
    recipe!("notify-on-wait"),
    recipe!("ssh-hosts"),
    recipe!("theme-schedule"),
    recipe!("scratchpad"),
    recipe!("broadcast-input"),
    recipe!("project"),
    recipe!("herdr-keys"),
    recipe!("util"),
    recipe!("toml"),
];

/// Helper modules: embedded and requireable, but not listed as user-facing recipes.
const HELPERS: &[&str] = &["util", "toml"];

/// Names of the user-facing recipes.
pub fn names() -> Vec<&'static str> {
    RECIPES
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| !HELPERS.contains(n))
        .collect()
}

pub fn source(name: &str) -> Option<&'static str> {
    RECIPES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

fn rt(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

pub(crate) fn install(lua: &mlua::Lua, lb: &Table, home: &Path) -> mlua::Result<()> {
    // package.searchers: preload, Lua path, <embedded recipes>, C searchers.
    let package: Table = lua.globals().get("package")?;
    let searchers: Table = package.get("searchers")?;
    let searcher = lua.create_function(|lua, name: String| {
        let Some(short) = name.strip_prefix("recipes.") else {
            return Ok((LV::String(lua.create_string("")?), LV::Nil));
        };
        let Some(src) = source(short) else {
            return Ok((
                LV::String(lua.create_string(format!("\n\tno embedded recipe '{short}'"))?),
                LV::Nil,
            ));
        };
        let chunk = format!("@recipes/{short}.lua");
        let f: Function = lua.load(src).set_name(chunk.as_str()).into_function()?;
        Ok((LV::Function(f), LV::String(lua.create_string(&chunk)?)))
    })?;
    let n = searchers.raw_len();
    // Shift entries 3.. up by one and put ours at 3 (Lua's table.insert(searchers, 3, f)).
    let mut i = n;
    while i >= 3 {
        let v: LV = searchers.raw_get(i)?;
        searchers.raw_set(i + 1, v)?;
        i -= 1;
    }
    searchers.raw_set(3.min(n + 1), searcher)?;

    let list = lua.create_table()?;
    for name in names() {
        list.push(name)?;
    }
    lb.set("recipes", list)?;

    install_trust(lua, lb, home)
}

fn install_trust(lua: &mlua::Lua, lb: &Table, home: &Path) -> mlua::Result<()> {
    let t = lua.create_table()?;
    let home: PathBuf = home.to_path_buf();

    // trust.read(path) -> { path, sha256, status = "trusted"|"new"|"changed", source } | nil, err
    let h = home.clone();
    t.set(
        "read",
        lua.create_function(
            move |lua, path: String| match trust::read(&h, Path::new(&path)) {
                Ok(r) => {
                    let out = lua.create_table()?;
                    out.set("path", r.path.to_string_lossy().into_owned())?;
                    out.set("sha256", r.sha256)?;
                    out.set("status", r.status.as_str())?;
                    out.set("source", r.source)?;
                    Ok((LV::Table(out), LV::Nil))
                }
                Err(e) => Ok((LV::Nil, LV::String(lua.create_string(&e)?))),
            },
        )?,
    )?;
    // trust.allow(path, sha256)
    let h = home.clone();
    t.set(
        "allow",
        lua.create_function(move |_, (path, sha): (String, String)| {
            trust::allow(&h, Path::new(&path), &sha).map_err(rt)
        })?,
    )?;
    // trust.forget(path) -> bool
    let h = home.clone();
    t.set(
        "forget",
        lua.create_function(move |_, path: String| {
            trust::forget(&h, Path::new(&path)).map_err(rt)
        })?,
    )?;
    // trust.list() -> { paths }
    let h = home;
    t.set(
        "list",
        lua.create_function(move |_, ()| Ok(trust::list(&h)))?,
    )?;
    lb.set("trust", t)?;

    // sha256(string) -> hex
    lb.set(
        "sha256",
        lua.create_function(|_, s: mlua::LuaString| Ok(trust::hex(&trust::sha256(&s.as_bytes()))))?,
    )?;
    Ok(())
}
