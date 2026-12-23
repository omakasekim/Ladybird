//! `lb config`: check, read and change the configuration.
//!
//! `check`, `path` and `docs` work offline (they never start or contact a server); `get`,
//! `set` and `unset` talk to the server, which owns the live config. `set` writes
//! `$LADYBIRD_HOME/settings.lua` through `config.set`; the user's init.lua is never modified.

use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};

use crate::Ctx;

#[derive(Subcommand)]
pub enum ConfigCmd {
    /// Check init.lua and settings.lua without starting a server (exit 1 on errors).
    Check,
    /// Print the effective value of a setting (dotted: font.size, theme, padding), or all.
    Get { key: Option<String> },
    /// Set a setting in settings.lua (VALUE is JSON if it parses, else a string) and reload.
    Set { key: String, value: String },
    /// Remove a settings.lua override.
    Unset { key: String },
    /// Print the paths of init.lua and settings.lua.
    Path,
    /// Print the settings reference (Markdown).
    Docs,
}

pub fn run(ctx: &Ctx, cmd: ConfigCmd) -> Result<i32> {
    match cmd {
        ConfigCmd::Check => check(ctx),
        ConfigCmd::Get { key } => {
            let cfg = ctx.call("config.get", json!({}))?;
            let v = match &key {
                Some(k) => lookup(&cfg, k).unwrap_or(Value::Null),
                None => cfg.clone(),
            };
            ctx.out(&v, || human_value(&v))?;
            // An empty line alone does not say whether the key is wrong or just not set.
            match key.filter(|_| v.is_null()) {
                None => Ok(0),
                Some(k) if lb_common::settings::find(&k).is_some() => {
                    lb_common::errln!("lb: {k} is not set (the default applies)");
                    Ok(0)
                }
                Some(k) => {
                    lb_common::errln!("lb: unknown setting {k} (lb config docs lists them)");
                    Ok(1)
                }
            }
        }
        ConfigCmd::Set { key, value } => set(ctx, &key, parse_value(&value)),
        ConfigCmd::Unset { key } => set(ctx, &key, Value::Null),
        ConfigCmd::Path => {
            let home = ctx.home()?;
            let init = home.join("init.lua");
            let settings = home.join("settings.lua");
            let v = json!({
                "init": init, "init_exists": init.exists(),
                "settings": settings, "settings_exists": settings.exists(),
            });
            ctx.out(&v, || {
                let mark = |p: &std::path::Path| if p.exists() { "" } else { " (missing)" };
                format!(
                    "{}{}\n{}{}",
                    init.display(),
                    mark(&init),
                    settings.display(),
                    mark(&settings)
                )
            })?;
            Ok(0)
        }
        ConfigCmd::Docs => {
            print!("{}", lb_config::reference::markdown());
            Ok(0)
        }
    }
}

fn check(ctx: &Ctx) -> Result<i32> {
    let home = ctx.home()?;
    let r = lb_config::check::check(&home);
    let v = json!({ "ok": r.ok(), "errors": r.errors, "warnings": r.warnings });
    ctx.out(&v, || human_report(&home, &r.errors, &r.warnings))?;
    Ok(if r.ok() { 0 } else { 1 })
}

fn set(ctx: &Ctx, key: &str, value: Value) -> Result<i32> {
    let res = ctx.call("config.set", json!({ "key": key, "value": value }))?;
    let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
    ctx.out(&res, || {
        let what = if value.is_null() {
            format!("unset {key} (settings.lua)")
        } else {
            format!("set {key} = {value} (settings.lua)")
        };
        if ok {
            what
        } else {
            let e = res
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            format!("{what}\nconfig error: {e}")
        }
    })?;
    Ok(if ok { 0 } else { 1 })
}

/// JSON when it parses (`14`, `true`, `"x"`, `["a"]`), otherwise the raw string.
pub fn parse_value(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_string()))
}

/// Dotted lookup in a `config.get` result: `theme` and `font.family` / `font.size` are top-level
/// fields, every other key is a setting. Keys of the settings reference work under the name used
/// there (`text.bidi`, `font.ligatures`), whatever name the server keeps them under.
pub fn lookup(cfg: &Value, key: &str) -> Option<Value> {
    if let Some(v) = lb_common::settings::find(key)
        .zip(cfg.get("settings"))
        .and_then(|(o, s)| o.read(s))
    {
        return Some(v.clone());
    }
    let mut cur = cfg;
    let mut found = true;
    for part in key.split('.') {
        match cur.get(part) {
            Some(v) => cur = v,
            None => {
                found = false;
                break;
            }
        }
    }
    if found {
        return Some(cur.clone());
    }
    cfg.get("settings").and_then(|s| s.get(key)).cloned()
}

fn human_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

pub fn human_report(home: &std::path::Path, errors: &[String], warnings: &[String]) -> String {
    let mut s = String::new();
    for f in ["init.lua", "settings.lua"] {
        let p = home.join(f);
        let state = if !p.exists() {
            "not present"
        } else if errors.iter().any(|e| e.starts_with(f)) {
            "error"
        } else {
            "ok"
        };
        s.push_str(&format!("{f}: {state}\n"));
    }
    for e in errors {
        s.push_str(&format!("error: {e}\n"));
    }
    for w in warnings {
        s.push_str(&format!("warning: {w}\n"));
    }
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    s.push_str(&format!(
        "{}, {}",
        plural(errors.len(), "error"),
        plural(warnings.len(), "warning")
    ));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_parse_as_json_or_string() {
        assert_eq!(parse_value("14"), json!(14));
        assert_eq!(parse_value("1.5"), json!(1.5));
        assert_eq!(parse_value("true"), json!(true));
        assert_eq!(
            parse_value("[\"Apple SD Gothic Neo\"]"),
            json!(["Apple SD Gothic Neo"])
        );
        assert_eq!(parse_value("\"x\""), json!("x"));
        assert_eq!(parse_value("Ladybird Day"), json!("Ladybird Day"));
        assert_eq!(parse_value(""), json!(""));
    }

    #[test]
    fn dotted_lookup() {
        let cfg = json!({
            "theme": "Ladybird Night",
            "font": { "family": "Menlo", "size": 13.0 },
            "settings": { "padding": 8, "font_ligatures": true, "a.b": 1 },
        });
        assert_eq!(lookup(&cfg, "theme"), Some(json!("Ladybird Night")));
        assert_eq!(lookup(&cfg, "font.size"), Some(json!(13.0)));
        assert_eq!(lookup(&cfg, "padding"), Some(json!(8)));
        assert_eq!(lookup(&cfg, "font.ligatures"), Some(json!(true)));
        assert_eq!(lookup(&cfg, "a.b"), Some(json!(1)));
        assert_eq!(lookup(&cfg, "nope"), None);
        // Every option of the settings reference reads back from the server's defaults, except
        // the ones in tables that have no default there.
        let cfg = serde_json::to_value(
            lb_config::Config::defaults(lb_config::Platform::Other).to_result(),
        )
        .unwrap();
        for o in lb_common::settings::OPTIONS {
            let table = o.key.split('.').next().unwrap_or("");
            if !lb_common::settings::TABLES.contains(&table) {
                assert!(lookup(&cfg, o.key).is_some(), "{}", o.key);
            }
        }
    }

    #[test]
    fn report_format() {
        let d = std::env::temp_dir().join(format!("lb-cfg-report-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        std::fs::write(d.join("init.lua"), "x").unwrap();
        let r = human_report(
            &d,
            &["init.lua:1: syntax error".into()],
            &["unknown setting \"paddin\" (did you mean \"padding\"?)".into()],
        );
        assert!(
            r.starts_with("init.lua: error\nsettings.lua: not present\n"),
            "{r}"
        );
        assert!(r.contains("error: init.lua:1: syntax error"));
        assert!(r.ends_with("1 error, 1 warning"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
