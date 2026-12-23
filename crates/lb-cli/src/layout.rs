//! `lb layout list|show|save|load|rename|rm`: workspace layouts (docs/sessions.md).

use crate::Ctx;
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::fmt::Write as _;

#[derive(Subcommand)]
pub enum LayoutCmd {
    /// List layouts from init.lua (`ladybird.layout`) and saved files.
    #[command(alias = "ls")]
    List,
    /// Print one layout's spec as JSON.
    Show { name: String },
    /// Save a session's tabs, splits, cwds, titles and commands as a layout (no env, no scrollback).
    Save {
        name: String,
        /// Session id or name (default: the active session).
        #[arg(long, short)]
        session: Option<String>,
        /// Overwrite a saved layout of that name.
        #[arg(long, short)]
        force: bool,
    },
    /// Open a layout as a session (returns the existing session of that name unless --new).
    Load {
        name: String,
        /// Session name (default: the layout's `session`, else its name).
        #[arg(long = "name", short = 'n')]
        session_name: Option<String>,
        /// Start every pane's command (saved layouts start none by default).
        #[arg(long, conflicts_with = "no_run")]
        run: bool,
        /// Start no commands: every pane is a shell.
        #[arg(long)]
        no_run: bool,
        /// Always create a new session.
        #[arg(long)]
        new: bool,
    },
    /// Rename a saved layout.
    #[command(alias = "mv")]
    Rename { name: String, to: String },
    /// Delete a saved layout.
    #[command(alias = "delete")]
    Rm { name: String },
}

pub fn run(ctx: &Ctx, cmd: LayoutCmd) -> Result<i32> {
    let mut conn = ctx.connect()?;
    match cmd {
        LayoutCmd::List => {
            let r = conn.call("layout.list", json!({}))?;
            ctx.out(&r, || render_list(&r))?;
        }
        LayoutCmd::Show { name } => {
            let r = conn.call("layout.get", json!({ "name": name }))?;
            let spec = r.get("spec").cloned().unwrap_or(Value::Null);
            ctx.out(&r, || {
                serde_json::to_string_pretty(&spec).unwrap_or_default()
            })?;
        }
        LayoutCmd::Save {
            name,
            session,
            force,
        } => {
            let mut p = json!({ "name": name, "force": force });
            if let Some(s) = session {
                p["session"] = json!(s);
            }
            let r = conn.call("layout.save", p)?;
            ctx.out(&r, || {
                let mut s = format!(
                    "saved layout {} ({} tabs, {} panes) to {}",
                    r["name"].as_str().unwrap_or("?"),
                    r["tabs"],
                    r["panes"],
                    r["path"].as_str().unwrap_or("?")
                );
                if r["redacted"].as_u64().unwrap_or(0) > 0 {
                    let _ = write!(
                        s,
                        "\n{} command(s) contained secrets: saved redacted, never run",
                        r["redacted"]
                    );
                }
                s
            })?;
        }
        LayoutCmd::Load {
            name,
            session_name,
            run,
            no_run,
            new,
        } => {
            let mut p = json!({ "name": name, "new": new });
            if let Some(s) = session_name {
                p["session_name"] = json!(s);
            }
            if run || no_run {
                p["run"] = json!(run);
            }
            let r = conn.call("layout.load", p)?;
            ctx.out(&r, || render_load(&r))?;
            if r["failed"].as_array().is_some_and(|f| !f.is_empty()) {
                return Ok(1);
            }
        }
        LayoutCmd::Rename { name, to } => {
            let r = conn.call("layout.rename", json!({ "name": name, "to": to }))?;
            ctx.out(&r, || {
                format!(
                    "renamed layout {name} to {}",
                    r["name"].as_str().unwrap_or("?")
                )
            })?;
        }
        LayoutCmd::Rm { name } => {
            let r = conn.call("layout.delete", json!({ "name": name }))?;
            ctx.out(&r, || format!("deleted layout {name}"))?;
        }
    }
    Ok(0)
}

fn render_list(r: &Value) -> String {
    let list = r["layouts"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return "no layouts (define one with ladybird.layout in init.lua, or `lb layout save NAME`)"
            .into();
    }
    let mut s = String::new();
    for l in list {
        let name = l["name"].as_str().unwrap_or("?");
        let source = l["source"].as_str().unwrap_or("?");
        if let Some(e) = l["error"].as_str() {
            let _ = writeln!(s, "{name:<20} {source:<7} error: {e}");
            continue;
        }
        let _ = writeln!(
            s,
            "{name:<20} {source:<7} {} tabs, {} panes",
            l["tabs"], l["panes"]
        );
    }
    s
}

fn render_load(r: &Value) -> String {
    let id = r["session"]["id"].as_str().unwrap_or("?");
    let name = r["session"]["name"].as_str().unwrap_or("");
    let mut s = if r["created"].as_bool() == Some(true) {
        let n = r["panes"].as_array().map_or(0, Vec::len);
        format!("opened {id} {name} ({n} panes)")
    } else {
        format!("{id} {name} is already open")
    };
    for w in r["warnings"].as_array().into_iter().flatten() {
        let _ = write!(s, "\nwarning: {}", w.as_str().unwrap_or(""));
    }
    for f in r["failed"].as_array().into_iter().flatten() {
        let _ = write!(
            s,
            "\nfailed: {} {}",
            f["pane"].as_str().unwrap_or("?"),
            f["error"].as_str().unwrap_or("")
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders() {
        let l = render_list(&json!({ "layouts": [
            { "name": "dev", "source": "config", "tabs": 2, "panes": 3 },
            { "name": "x", "source": "saved", "error": "bad" }
        ] }));
        assert!(l.contains("dev") && l.contains("config") && l.contains("2 tabs, 3 panes"));
        assert!(l.contains("error: bad"));
        assert!(render_list(&json!({ "layouts": [] })).contains("no layouts"));
        let o = render_load(
            &json!({ "created": true, "session": { "id": "s2", "name": "dev" },
            "panes": ["p1", "p2"], "warnings": ["w"], "failed": [] }),
        );
        assert_eq!(o, "opened s2 dev (2 panes)\nwarning: w");
        let o = render_load(&json!({ "created": false, "session": { "id": "s2", "name": "dev" } }));
        assert!(o.contains("already open"));
    }
}
