//! Reading and writing `$LADYBIRD_HOME/settings.lua` overrides written by the GUI Settings UI.
//!
//! `settings.lua` is loaded right after `init.lua`, so values here take precedence without ever
//! modifying `init.lua`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mlua::{LuaOptions, StdLib, Table, Value as LV, VmState};
use serde_json::{Map, Number, Value};

pub const FILENAME: &str = "settings.lua";
const TMP_FILENAME: &str = "settings.lua.tmp";
const READ_BUDGET: Duration = Duration::from_secs(1);
const MAX_DEPTH: u8 = 32;

const HEADER: &str = "\
-- Ladybird settings.lua: written by the Settings panel. Your init.lua is never modified.
-- Edit init.lua for your own config; values here override it.
";

/// Read `$LADYBIRD_HOME/settings.lua` in a fresh minimal Lua state (only a stub `ladybird.set`
/// table capture; no `io`, `os`, `package` or `debug`) and return the merged table as JSON.
///
/// Nested tables such as `font = { size = 14 }` stay nested JSON objects. A missing or broken
/// file returns an empty map.
pub fn read(home: &Path) -> Map<String, Value> {
    let path = home.join(FILENAME);
    let Ok(src) = fs::read_to_string(&path) else {
        return Map::new();
    };
    parse(&src).unwrap_or_default()
}

/// Evaluate `settings.lua` source in a minimal Lua state and return the merged overrides.
fn parse(src: &str) -> mlua::Result<Map<String, Value>> {
    let lua = mlua::Lua::new_with(StdLib::NONE, LuaOptions::default())?;
    let epoch = Instant::now();
    let deadline = Arc::new(AtomicU64::new(
        (epoch.elapsed() + READ_BUDGET).as_millis() as u64
    ));
    let dl = deadline.clone();
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(20_000),
        move |_lua, _dbg| {
            let d = dl.load(Ordering::Relaxed);
            if d != 0 && epoch.elapsed().as_millis() as u64 > d {
                return Err(mlua::Error::RuntimeError("timed out".into()));
            }
            Ok(VmState::Continue)
        },
    )?;

    let out = Arc::new(Mutex::new(Map::new()));
    let out_cb = out.clone();
    let lb = lua.create_table()?;
    lb.set(
        "set",
        lua.create_function(move |_, t: Table| {
            let Value::Object(incoming) = table_to_json(&t, 0)? else {
                return Err(mlua::Error::RuntimeError(
                    "ladybird.set expects a table with string keys".into(),
                ));
            };
            let mut g = match out_cb.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            merge_objects(&mut g, incoming);
            Ok(())
        })?,
    )?;
    lua.globals().set("ladybird", lb)?;
    lua.load(src)
        .set_name("@settings.lua")
        .set_mode(mlua::chunk::ChunkMode::Text)
        .exec()?;
    let map = match out.lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    Ok(map)
}

fn merge_objects(dst: &mut Map<String, Value>, src: Map<String, Value>) {
    for (k, v) in src {
        match (dst.get_mut(&k), v) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_objects(existing, incoming);
            }
            (_, val) => {
                dst.insert(k, val);
            }
        }
    }
}

fn lua_to_json(v: LV, depth: u8) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::RuntimeError("nesting too deep".into()));
    }
    match v {
        LV::Nil => Ok(Value::Null),
        LV::Boolean(b) => Ok(Value::Bool(b)),
        LV::Integer(i) => Ok(Value::Number(i.into())),
        LV::Number(n) => Ok(Number::from_f64(n).map_or(Value::Null, Value::Number)),
        LV::String(s) => Ok(Value::String(s.to_str()?.to_owned())),
        LV::Table(t) => table_to_json(&t, depth + 1),
        _ => Err(mlua::Error::RuntimeError(
            "unsupported value type in settings.lua".into(),
        )),
    }
}

fn table_to_json(t: &Table, depth: u8) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::RuntimeError("nesting too deep".into()));
    }
    if t.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    // Check whether the table is a dense 1-based array or a string-keyed map.
    let mut is_array = true;
    let mut int_entries: Vec<(usize, Value)> = Vec::new();
    let mut obj = Map::new();
    for pair in t.pairs::<LV, LV>() {
        let (k, v) = pair?;
        let jv = lua_to_json(v, depth)?;
        match k {
            LV::Integer(i) if is_array && i >= 1 => {
                if let Ok(idx) = usize::try_from(i) {
                    int_entries.push((idx, jv));
                } else {
                    is_array = false;
                }
            }
            LV::String(s) => {
                is_array = false;
                obj.insert(s.to_str()?.to_owned(), jv);
            }
            _ => {
                return Err(mlua::Error::RuntimeError(
                    "settings.lua table keys must be strings or 1-based integers".into(),
                ));
            }
        }
    }
    if is_array && obj.is_empty() {
        int_entries.sort_by_key(|(i, _)| *i);
        let dense = int_entries
            .iter()
            .enumerate()
            .all(|(pos, (idx, _))| *idx == pos + 1);
        if dense {
            return Ok(Value::Array(
                int_entries.into_iter().map(|(_, v)| v).collect(),
            ));
        }
        return Err(mlua::Error::RuntimeError(
            "settings.lua array keys must be contiguous starting at 1".into(),
        ));
    }
    if !int_entries.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "settings.lua cannot mix array and string keys in one table".into(),
        ));
    }
    Ok(Value::Object(obj))
}

/// Update a dotted key (for example `"theme"`, `"font.size"`, `"font.ligatures"`, `"status_bar"`)
/// in `$LADYBIRD_HOME/settings.lua` and write it atomically with mode `0600` on Unix.
///
/// Passing `Value::Null` removes the key (and prunes empty parent tables). `init.lua` is never
/// touched.
pub fn set(home: &Path, key: &str, value: Value) -> io::Result<()> {
    let segments: Vec<&str> = key.split('.').collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid setting key \"{key}\""),
        ));
    }

    let mut map = read(home);
    if value.is_null() {
        remove_path(&mut map, &segments);
    } else {
        insert_path(&mut map, &segments, value);
    }

    let content = render(&map);
    write_atomic(home, &content)
}

fn insert_path(map: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((head, tail)) = path.split_first() else {
        return;
    };
    if tail.is_empty() {
        map.insert((*head).to_owned(), value);
        return;
    }
    let entry = map
        .entry((*head).to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Value::Object(child) = entry {
        insert_path(child, tail, value);
    }
}

fn remove_path(map: &mut Map<String, Value>, path: &[&str]) -> bool {
    let Some((head, tail)) = path.split_first() else {
        return false;
    };
    if tail.is_empty() {
        return map.remove(*head).is_some();
    }
    let mut prune = false;
    let removed = if let Some(Value::Object(child)) = map.get_mut(*head) {
        let r = remove_path(child, tail);
        prune = child.is_empty();
        r
    } else {
        false
    };
    if prune {
        map.remove(*head);
    }
    removed
}

fn write_atomic(home: &Path, content: &str) -> io::Result<()> {
    fs::create_dir_all(home)?;
    let tmp = home.join(TMP_FILENAME);
    let dest = home.join(FILENAME);

    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, &dest)
}

/// Format an overrides map as deterministic, valid Lua source.
pub fn render(map: &Map<String, Value>) -> String {
    let mut out = String::from(HEADER);
    if map.is_empty() {
        out.push_str("ladybird.set {}\n");
        return out;
    }
    out.push_str("ladybird.set {\n");
    let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
    for (k, v) in sorted {
        out.push_str("  ");
        out.push_str(&format_lua_key(k));
        out.push_str(" = ");
        out.push_str(&format_lua_value(v, 1));
        out.push_str(",\n");
    }
    out.push_str("}\n");
    out
}

fn is_scalar(v: &Value) -> bool {
    !matches!(v, Value::Object(_) | Value::Array(_))
}

fn format_lua_value(v: &Value, indent: usize) -> String {
    match v {
        Value::Null => "nil".to_owned(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    "nil".to_owned()
                } else if f == 0.0 {
                    "0".to_owned()
                } else {
                    f.to_string()
                }
            } else {
                "nil".to_owned()
            }
        }
        Value::String(s) => format_lua_string(s),
        Value::Array(items) => {
            if items.is_empty() {
                return "{}".to_owned();
            }
            if items.iter().all(is_scalar) {
                let parts: Vec<String> = items.iter().map(|x| format_lua_value(x, 0)).collect();
                return format!("{{ {} }}", parts.join(", "));
            }
            let pad = "  ".repeat(indent + 1);
            let close_pad = "  ".repeat(indent);
            let mut s = String::from("{\n");
            for item in items {
                s.push_str(&pad);
                s.push_str(&format_lua_value(item, indent + 1));
                s.push_str(",\n");
            }
            s.push_str(&close_pad);
            s.push('}');
            s
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_owned();
            }
            let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            if sorted.len() == 1
                && let Some((k, val)) = sorted.iter().next()
                && is_scalar(val)
            {
                return format!("{{ {} = {} }}", format_lua_key(k), format_lua_value(val, 0));
            }
            let pad = "  ".repeat(indent + 1);
            let close_pad = "  ".repeat(indent);
            let mut s = String::from("{\n");
            for (k, val) in sorted {
                s.push_str(&pad);
                s.push_str(&format_lua_key(k));
                s.push_str(" = ");
                s.push_str(&format_lua_value(val, indent + 1));
                s.push_str(",\n");
            }
            s.push_str(&close_pad);
            s.push('}');
            s
        }
    }
}

fn is_lua_keyword(s: &str) -> bool {
    matches!(
        s,
        "and"
            | "break"
            | "do"
            | "else"
            | "elseif"
            | "end"
            | "false"
            | "for"
            | "function"
            | "goto"
            | "if"
            | "in"
            | "local"
            | "nil"
            | "not"
            | "or"
            | "repeat"
            | "return"
            | "then"
            | "true"
            | "until"
            | "while"
    )
}

fn is_valid_lua_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return false;
    }
    !is_lua_keyword(s)
}

fn format_lua_key(k: &str) -> String {
    if is_valid_lua_ident(k) {
        k.to_owned()
    } else {
        format!("[{}]", format_lua_string(k))
    }
}

fn format_lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                out.push_str(&format!("\\{:03}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_home(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("lb-config-overrides-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_and_broken_return_empty_map() {
        let h = temp_home("missing");
        assert!(read(&h).is_empty());

        fs::write(h.join(FILENAME), "not valid lua {{{").unwrap();
        assert!(read(&h).is_empty());

        // No io/os available in minimal reader state.
        fs::write(
            h.join(FILENAME),
            "local x = os.getenv('HOME'); ladybird.set { theme = x }",
        )
        .unwrap();
        assert!(read(&h).is_empty());

        // Infinite loop stopped by watchdog.
        fs::write(h.join(FILENAME), "while true do end").unwrap();
        assert!(read(&h).is_empty());

        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn round_trip_nested_removal_and_determinism() {
        let h = temp_home("roundtrip");
        set(&h, "theme", json!("Ladybird Day")).unwrap();
        set(&h, "font.size", json!(14)).unwrap();
        let src1 = fs::read_to_string(h.join(FILENAME)).unwrap();
        assert_eq!(
            src1,
            concat!(
                "-- Ladybird settings.lua: written by the Settings panel. Your init.lua is never modified.\n",
                "-- Edit init.lua for your own config; values here override it.\n",
                "ladybird.set {\n",
                "  font = { size = 14 },\n",
                "  theme = \"Ladybird Day\",\n",
                "}\n",
            )
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(h.join(FILENAME)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Write in reverse order to a second dir -> identical output.
        let h2 = temp_home("roundtrip2");
        set(&h2, "font.size", json!(14)).unwrap();
        set(&h2, "theme", json!("Ladybird Day")).unwrap();
        let src2 = fs::read_to_string(h2.join(FILENAME)).unwrap();
        assert_eq!(src1, src2);

        set(&h, "font.ligatures", json!(true)).unwrap();
        set(&h, "font.fallback", json!(["Symbols Nerd Font", "Menlo"])).unwrap();
        set(&h, "status_bar", json!(true)).unwrap();
        let m = read(&h);
        assert_eq!(m["theme"], json!("Ladybird Day"));
        assert_eq!(m["status_bar"], json!(true));
        assert_eq!(m["font"]["size"], json!(14));
        assert_eq!(m["font"]["ligatures"], json!(true));
        assert_eq!(m["font"]["fallback"], json!(["Symbols Nerd Font", "Menlo"]));

        // Removal prunes nested keys and empty parent tables.
        set(&h, "font.size", Value::Null).unwrap();
        set(&h, "font.ligatures", Value::Null).unwrap();
        set(&h, "font.fallback", Value::Null).unwrap();
        let m = read(&h);
        assert!(!m.contains_key("font"));
        assert_eq!(m["theme"], json!("Ladybird Day"));

        set(&h, "theme", Value::Null).unwrap();
        set(&h, "status_bar", Value::Null).unwrap();
        assert!(read(&h).is_empty());
        assert_eq!(
            fs::read_to_string(h.join(FILENAME)).unwrap(),
            "-- Ladybird settings.lua: written by the Settings panel. Your init.lua is never modified.\n\
             -- Edit init.lua for your own config; values here override it.\n\
             ladybird.set {}\n"
        );

        let _ = fs::remove_dir_all(&h);
        let _ = fs::remove_dir_all(&h2);
    }

    #[test]
    fn escaping_tricky_strings_and_non_ident_keys() {
        let h = temp_home("escape");
        let tricky = "quote \" slash \\ nl \n cr \r tab \t nul \0 bell \x07 esc \x1b del \x7f 123";
        set(&h, "weird-key", json!(tricky)).unwrap();
        set(&h, "local", json!("keyword key")).unwrap();
        set(&h, "123", json!("digit key")).unwrap();
        let src = fs::read_to_string(h.join(FILENAME)).unwrap();
        assert!(src.contains("[\"weird-key\"] = "));
        assert!(src.contains("[\"local\"] = "));
        assert!(src.contains("[\"123\"] = "));
        assert!(src.contains("\\000"));
        assert!(src.contains("\\007"));
        assert!(src.contains("\\027"));
        assert!(src.contains("\\127"));
        assert!(src.contains("\\\""));
        assert!(src.contains("\\\\"));
        assert!(src.contains("\\n"));

        let m = read(&h);
        assert_eq!(m["weird-key"], json!(tricky));
        assert_eq!(m["local"], json!("keyword key"));
        assert_eq!(m["123"], json!("digit key"));

        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn init_lua_untouched_after_set() {
        let h = temp_home("init-untouched");
        let orig = b"ladybird.set { theme = 'Nord', padding = 12 }\n-- user comment\n";
        fs::write(h.join("init.lua"), orig).unwrap();

        set(&h, "theme", json!("Dracula")).unwrap();
        set(&h, "font.size", json!(16)).unwrap();
        set(&h, "theme", Value::Null).unwrap();

        let after = fs::read(h.join("init.lua")).unwrap();
        assert_eq!(after.as_slice(), orig);
        assert!(!h.join(TMP_FILENAME).exists());

        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn multiple_set_calls_deep_merge() {
        let h = temp_home("deep-merge");
        fs::write(
            h.join(FILENAME),
            "ladybird.set { font = { size = 14 } }\nladybird.set { font = { ligatures = true } }\n",
        )
        .unwrap();
        let m = read(&h);
        assert_eq!(m["font"], json!({ "size": 14, "ligatures": true }));
        let _ = fs::remove_dir_all(&h);
    }
}
