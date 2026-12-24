//! `lb attention` and `lb wait --until/--fresh` (v0.6, docs/attention.md).

use crate::Ctx;
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};

#[derive(Subcommand, Debug)]
pub enum AttnCmd {
    /// List panes that need you (default).
    Ls,
    /// Mark a pane seen: clears unread, bell and finished.
    Ack {
        /// Pane id or label (default $LADYBIRD_PANE).
        target: Option<String>,
    },
}

pub fn run(ctx: &Ctx, cmd: Option<AttnCmd>, agents: bool, all: bool) -> Result<i32> {
    match cmd.unwrap_or(AttnCmd::Ls) {
        AttnCmd::Ls => {
            let res = ctx
                .connect()?
                .call("attention.list", json!({ "agents": agents, "needs": !all }))?;
            ctx.out(&res, || table(&res))?;
            Ok(0)
        }
        AttnCmd::Ack { target } => {
            let target = target
                .or_else(|| {
                    std::env::var("LADYBIRD_PANE")
                        .ok()
                        .filter(|s| !s.is_empty())
                })
                .ok_or_else(|| anyhow::anyhow!("no target: pass a pane id or label"))?;
            let res = ctx
                .connect()?
                .call("attention.ack", json!({ "target": target }))?;
            ctx.out(&res, String::new)?;
            Ok(0)
        }
    }
}

/// One word for a pane's attention, strongest first.
pub fn word(a: &Value) -> &'static str {
    match a.get("need").and_then(Value::as_str) {
        Some("approval") => "approval",
        Some("input") => "input",
        Some("bell") => "bell",
        Some("stalled") => "stalled",
        _ if a
            .get("finished")
            .and_then(Value::as_i64)
            .is_some_and(|c| c != 0) =>
        {
            "failed"
        }
        _ if a.get("finished").is_some() => "finished",
        _ if a.get("unread").and_then(Value::as_bool) == Some(true) => "unread",
        Some("prompt") => "prompt",
        _ => "-",
    }
}

/// `30s`, `4m`, `2h`, `3d`.
pub fn short_age(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn table(res: &Value) -> String {
    let rows = res
        .get("panes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if rows.is_empty() {
        return "nothing needs you".into();
    }
    let mut out = String::new();
    for r in &rows {
        let id = r.get("pane").and_then(Value::as_str).unwrap_or("?");
        let name = r
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| r.get("title").and_then(Value::as_str))
            .unwrap_or("");
        let a = r.get("attention").cloned().unwrap_or(json!({}));
        let state = r.get("state").and_then(Value::as_str).unwrap_or("");
        let age = short_age(r.get("elapsed_s").and_then(Value::as_u64).unwrap_or(0));
        let last = r.get("last_line").and_then(Value::as_str).unwrap_or("");
        let last: String = last.chars().take(60).collect();
        let name: String = name.chars().take(20).collect();
        out.push_str(&format!(
            "{id:<5} {name:<20} {:<9} {state:<8} {age:>4}  {last}\n",
            word(&a)
        ));
    }
    out
}

/// `lb wait --until … [--fresh]`. Exit code: the process exit code, else the finished
/// command's code (prompt), else 0 (1 when the status is failed).
pub fn wait(
    ctx: &Ctx,
    target: &str,
    until: Option<String>,
    fresh: bool,
    timeout: Option<f64>,
) -> Result<i32> {
    let mut p = json!({ "target": target, "fresh": fresh });
    if let Some(u) = &until {
        p["until"] = json!(u);
    }
    if let Some(t) = timeout {
        p["timeout_s"] = json!(t);
    }
    let mut c = ctx.connect()?;
    if (until.is_some() || fresh)
        && let Some(v) = c.server_version()
        && lb_common::version::major_minor(&v).is_some_and(|v| v < (0, 6))
    {
        // It would ignore both options and answer for something else.
        anyhow::bail!(
            "the running server is Ladybird {v}, which does not know --until and --fresh. \
             Restart it to upgrade: lb kill-server, then any lb command (sessions are kept; \
             running programs are stopped)"
        );
    }
    let res = c.call("wait", p)?;
    let code = exit_code(&res);
    ctx.out(&res, || {
        let state = res
            .pointer("/status/state")
            .and_then(Value::as_str)
            .unwrap_or("done");
        let a = res.get("attention").cloned().unwrap_or(json!({}));
        let mut s = match word(&a) {
            "-" => state.to_string(),
            w => format!("{state} ({w})"),
        };
        if let Some(c) = res
            .get("exit_code")
            .and_then(Value::as_i64)
            .or_else(|| a.get("finished").and_then(Value::as_i64))
        {
            s.push_str(&format!(" exit {c}"));
        }
        s
    })?;
    Ok(code)
}

fn exit_code(res: &Value) -> i32 {
    if let Some(c) = res
        .get("exit_code")
        .and_then(Value::as_i64)
        .or_else(|| res.pointer("/attention/finished").and_then(Value::as_i64))
    {
        return c as i32;
    }
    match res.pointer("/status/state").and_then(Value::as_str) {
        Some("failed") => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_codes() {
        assert_eq!(
            word(&json!({"need": "approval", "unread": true})),
            "approval"
        );
        assert_eq!(word(&json!({"need": "prompt", "finished": 2})), "failed");
        assert_eq!(word(&json!({"need": "prompt", "finished": 0})), "finished");
        assert_eq!(word(&json!({"unread": true})), "unread");
        assert_eq!(word(&json!({"need": "prompt"})), "prompt");
        assert_eq!(word(&json!({})), "-");
        assert_eq!(
            exit_code(&json!({"exit_code": 3, "attention": {"finished": 1}})),
            3
        );
        assert_eq!(exit_code(&json!({"attention": {"finished": 4}})), 4);
        assert_eq!(exit_code(&json!({"status": {"state": "failed"}})), 1);
        assert_eq!(short_age(59), "59s");
        assert_eq!(short_age(3600), "1h");
        let t = table(
            &json!({"panes": [{"pane": "p3", "label": "claude", "state": "waiting",
            "elapsed_s": 75, "attention": {"need": "approval"}, "last_line": "Do you want to proceed?"}]}),
        );
        assert!(
            t.starts_with("p3    claude               approval  waiting    1m  Do you"),
            "{t}"
        );
        assert_eq!(table(&json!({"panes": []})), "nothing needs you");
    }
}
