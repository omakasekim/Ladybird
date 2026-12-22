//! `ai.context` (v0.5, localai): one command block, ready to show a local model.
//!
//! The server never talks to a model itself; `lb ask` and the GUI call this, show or send
//! the result (docs/SECURITY.md "Local AI"). What it guarantees:
//! - panes marked `history.private` (or every pane, with `history.private = true`) are
//!   refused before any text is read, and so are commands typed with a leading space;
//! - the command, output and question go through the history secret redaction
//!   (`history.rs` `DEFAULT_EXCLUDES` plus `history.exclude`);
//! - at most `lines` (default 200, max 2000) trailing lines and 64 KiB of output.

use crate::server::{ApiErr, ApiResult, Server};
use serde_json::{Value, json};

const DEFAULT_LINES: usize = 200;
const MAX_LINES: usize = 2000;
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Characters.
const MAX_QUESTION_BYTES: usize = 8 * 1024;

/// `ai.context { target, block?: "last" | "last_failed" | id, lines?, question? }` →
/// `{ pane, block, command, exit_code, cwd, output, omitted_lines, redactions, question? }`.
/// Without `target`, only the question is redacted: `{ question, redactions }`.
pub fn context(srv: &Server, p: &Value) -> ApiResult<Value> {
    let Some(target) = p.get("target").and_then(Value::as_str) else {
        let settings = srv.config.read().result.settings.clone();
        let mut q: String = p
            .get("question")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(MAX_QUESTION_BYTES)
            .collect();
        let n = crate::history::redact_with(&settings, &mut q);
        return Ok(json!({ "question": q, "redactions": n }));
    };
    let num = srv.resolve(target)?;
    let id = format!("p{num}");
    if let Some(h) = srv.history.get()
        && h.private_for(srv, &id)
    {
        return Err(ApiErr::conflict(format!(
            "{id} is private (history.private): its output is never sent to a model"
        )));
    }
    let lines = p
        .get("lines")
        .and_then(Value::as_u64)
        .map_or(DEFAULT_LINES, |n| (n as usize).clamp(1, MAX_LINES));
    let rt = srv
        .pane_rt(num)
        .ok_or_else(|| ApiErr::not_found("pane has no terminal"))?;
    let (block, mut output) = {
        let inner = rt.inner.lock();
        let blocks = inner.term.blocks();
        let b = match p.get("block") {
            None | Some(Value::Null) => blocks
                .iter()
                .rev()
                .find(|b| b.output_end.is_some())
                .or(blocks.last()),
            Some(Value::String(x)) if x == "last" => blocks
                .iter()
                .rev()
                .find(|b| b.output_end.is_some())
                .or(blocks.last()),
            Some(Value::String(x)) if x == "last_failed" => blocks
                .iter()
                .rev()
                .find(|b| b.exit_code.is_some_and(|c| c != 0)),
            Some(Value::Number(n)) => {
                let n = n.as_u64().ok_or_else(|| ApiErr::bad("bad block id"))?;
                blocks.iter().find(|b| b.id == n)
            }
            Some(Value::String(x)) => {
                let n: u64 = x
                    .parse()
                    .map_err(|_| ApiErr::bad("block must be \"last\", \"last_failed\" or an id"))?;
                blocks.iter().find(|b| b.id == n)
            }
            _ => {
                return Err(ApiErr::bad(
                    "block must be \"last\", \"last_failed\" or an id",
                ));
            }
        }
        .cloned()
        .ok_or_else(|| match p.get("block").and_then(Value::as_str) {
            Some("last_failed") => ApiErr::not_found(format!("no failed command in {id}")),
            _ if blocks.is_empty() => {
                ApiErr::not_found("no command blocks (shell integration off?)")
            }
            _ => ApiErr::not_found("no such block"),
        })?;
        if b.space_prefixed {
            return Err(ApiErr::conflict(
                "that command was typed with a leading space (kept out of history): not sent",
            ));
        }
        let out = inner.term.block_output(b.id).unwrap_or_default();
        (b, out)
    };
    let cwd = srv
        .model
        .lock()
        .panes
        .get(&num)
        .map(|p| p.cwd.clone())
        .unwrap_or_default();

    // Trailing lines first, then the byte cap (keeping the end, where errors usually are).
    let all: Vec<&str> = output.trim_end_matches('\n').lines().collect();
    let keep = all.len().min(lines);
    let mut omitted = all.len() - keep;
    let mut text = all[all.len() - keep..].join("\n");
    if text.len() > MAX_OUTPUT_BYTES {
        let mut cut = text.len() - MAX_OUTPUT_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        // Start at a line boundary.
        let cut = text[cut..].find('\n').map_or(cut, |i| cut + i + 1);
        omitted += text[..cut].matches('\n').count();
        text = text[cut..].to_owned();
    }
    output = text;

    let settings = srv.config.read().result.settings.clone();
    let mut command = block.command.clone().unwrap_or_default();
    let mut redactions = crate::history::redact_with(&settings, &mut command);
    redactions += crate::history::redact_with(&settings, &mut output);
    let mut res = json!({
        "pane": id,
        "block": block.id,
        "command": command,
        "exit_code": block.exit_code,
        "cwd": cwd,
        "output": output,
        "omitted_lines": omitted,
    });
    if let Some(q) = p.get("question").and_then(Value::as_str) {
        let mut q: String = q.chars().take(MAX_QUESTION_BYTES).collect();
        redactions += crate::history::redact_with(&settings, &mut q);
        res["question"] = json!(q);
    }
    res["redactions"] = json!(redactions);
    Ok(res)
}
