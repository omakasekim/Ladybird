//! `lb ask` and `lb explain` (v0.5, localai): ask a local model about a command block.
//!
//! Off unless `ai.enabled = true` (docs/SECURITY.md "Local AI"). The block comes from the
//! server's `ai.context`, which redacts secrets and refuses private panes; the model must be
//! on a loopback address unless `ai.allow_remote = true`. The answer streams to stdout with
//! control characters stripped. Nothing is ever run.

use crate::Ctx;
use anyhow::{Result, anyhow, bail};
use clap::Args;
use lb_ai::{AiConfig, BlockContext};
use serde_json::{Value, json};
use std::io::Write;

#[derive(Args, Debug)]
pub struct AskArgs {
    /// The question. With a pane, the selected command block is sent along with it.
    #[arg(required = true, num_args = 1..)]
    pub question: Vec<String>,
    #[command(flatten)]
    pub c: Common,
    /// This command block id (see `lb blocks`).
    #[arg(long, value_name = "N", conflicts_with = "last_failed")]
    pub block: Option<u64>,
    /// The newest command that exited non-zero.
    #[arg(long)]
    pub last_failed: bool,
    /// Send only the question, no terminal output.
    #[arg(long, conflicts_with_all = ["block", "last_failed", "pane"])]
    pub no_context: bool,
}

#[derive(Args, Debug)]
pub struct ExplainArgs {
    #[command(flatten)]
    pub c: Common,
}

#[derive(Args, Debug)]
pub struct Common {
    /// Pane id or label (default: the pane this runs in, $LADYBIRD_PANE).
    #[arg(long, short)]
    pub pane: Option<String>,
    /// Print exactly what would be sent (endpoint, model, prompt) and send nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// Model for this question (default: ai.model).
    #[arg(long, short)]
    pub model: Option<String>,
}

pub fn ask(ctx: &Ctx, a: AskArgs) -> Result<i32> {
    let block = match (a.block, a.last_failed) {
        (Some(n), _) => Some(json!(n)),
        (None, true) => Some(json!("last_failed")),
        _ => None,
    };
    let q = a.question.join(" ");
    run(ctx, &q, a.c, block, !a.no_context)
}

pub fn explain(ctx: &Ctx, a: ExplainArgs) -> Result<i32> {
    run(
        ctx,
        lb_ai::EXPLAIN_QUESTION,
        a.c,
        Some(json!("last_failed")),
        true,
    )
}

/// `settings.ai`: from the local server, or (with --server) from the local init.lua, so a
/// remote server can never choose where this machine sends text.
fn config(ctx: &Ctx, conn: &mut crate::conn::Conn) -> Result<AiConfig> {
    if ctx.remote().is_some() {
        let (cfg, _) = lb_config::Config::load(&ctx.home()?);
        let settings = Value::Object(cfg.settings);
        return Ok(AiConfig::from_settings(&settings));
    }
    let v = conn.call("config.get", json!({}))?;
    Ok(AiConfig::from_settings(&v["settings"]))
}

fn run(
    ctx: &Ctx,
    question: &str,
    c: Common,
    block: Option<Value>,
    with_context: bool,
) -> Result<i32> {
    if question.trim().is_empty() {
        bail!("empty question");
    }
    let mut conn = ctx.connect()?;
    let mut cfg = config(ctx, &mut conn)?;
    if let Some(m) = c.model {
        cfg.model = m;
    }
    if !cfg.enabled && !c.dry_run {
        bail!("{}", lb_ai::Error::Disabled);
    }
    let target = if with_context {
        match c.pane {
            Some(p) => Some(p),
            None => std::env::var("LADYBIRD_PANE")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    } else {
        None
    };
    if target.is_none() && block.is_some() {
        bail!("no pane: pass --pane P or run inside a Ladybird pane ($LADYBIRD_PANE)");
    }
    let mut p = json!({ "question": question, "lines": cfg.max_context_lines.max(1) });
    if let Some(t) = &target {
        p["target"] = json!(t);
        if let Some(b) = &block {
            p["block"] = b.clone();
        }
    }
    let res = conn.call("ai.context", p).map_err(|e| {
        if e.to_string().contains("unknown method") {
            anyhow!("this server is too old for `lb ask` (needs ai.context, v0.5)")
        } else {
            e
        }
    })?;
    drop(conn);
    let question = lb_ai::clean(res["question"].as_str().unwrap_or(question));
    let bctx = target.as_ref().map(|_| BlockContext::from_value(&res));
    let msgs = lb_ai::messages(&question, bctx.as_ref());
    let redactions = res["redactions"].as_u64().unwrap_or(0);
    let checked = lb_ai::resolve(&cfg);

    if c.dry_run {
        let (api, err) = match &checked {
            Ok(t) => (format!("{:?}", t.api).to_lowercase(), None),
            Err(e) => (String::new(), Some(e.to_string())),
        };
        let v = json!({
            "enabled": cfg.enabled,
            "endpoint": cfg.endpoint,
            "model": cfg.model,
            "api": api,
            "refused": err,
            "redactions": redactions,
            "messages": msgs.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        });
        ctx.out(&v, || {
            let mut s = format!(
                "endpoint: {} ({})\nmodel: {}\nredacted secrets: {redactions}\n",
                cfg.endpoint,
                if api.is_empty() { "?" } else { &api },
                cfg.model
            );
            if !cfg.enabled {
                s.push_str("note: ai.enabled is false, so nothing would be sent\n");
            }
            if let Some(e) = &err {
                s.push_str(&format!("note: would be refused: {e}\n"));
            }
            s.push('\n');
            s.push_str(&lb_ai::render_prompt(&msgs));
            s
        })?;
        return Ok(0);
    }
    let t = checked.map_err(|e| anyhow!("{e}"))?;

    let what = match &bctx {
        Some(b) => format!(
            "{} block {} ({}{} lines{})",
            b.pane,
            b.block.map_or("?".into(), |n| n.to_string()),
            b.exit_code.map_or(String::new(), |c| format!("exit {c}, ")),
            b.output.lines().count(),
            if redactions > 0 {
                format!(", {redactions} secrets redacted")
            } else {
                String::new()
            }
        ),
        None => "your question only".into(),
    };
    if !ctx.json_mode() {
        eprintln!(
            "lb: asking {} at {}:{} about {what}; --dry-run shows the prompt",
            cfg.model, t.host, t.port
        );
    }
    let json = ctx.json_mode();
    let mut out = std::io::stdout().lock();
    let mut ended_nl = true;
    let answer = lb_ai::chat(&cfg, &msgs, None, &mut |chunk| {
        if !json {
            let _ = out.write_all(chunk.as_bytes());
            let _ = out.flush();
            ended_nl = chunk.ends_with('\n');
        }
    });
    let answer = match answer {
        Ok(a) => a,
        Err(e) => {
            if !json && !ended_nl {
                let _ = out.write_all(b"\n");
            }
            bail!("{e}");
        }
    };
    if json {
        let v = json!({
            "answer": answer,
            "suggested_command": lb_ai::suggested_command(&answer),
            "model": cfg.model,
            "pane": bctx.as_ref().map(|b| b.pane.clone()),
            "block": bctx.as_ref().and_then(|b| b.block),
            "redactions": redactions,
        });
        serde_json::to_writer(&mut out, &v)?;
        out.write_all(b"\n")?;
    } else if !ended_nl {
        out.write_all(b"\n")?;
    }
    Ok(0)
}
