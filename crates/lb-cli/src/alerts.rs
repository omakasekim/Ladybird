//! `lb alerts ls|test|rm`: the devices that get an alert when a pane waits (see lb-server push). They are added
//! in the page of the device, because only its browser can give the address to send to.

use crate::Ctx;
use crate::text::clean_value;
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::fmt::Write as _;

#[derive(Subcommand)]
pub enum AlertsCmd {
    /// List the devices, where their alerts go and how the last one went (the default).
    #[command(alias = "list")]
    Ls,
    /// Send an alert to a device now.
    Test {
        /// Its id in `lb alerts`, like d1.
        device: String,
    },
    /// No more alerts for a device, for example a phone that is lost.
    #[command(alias = "remove")]
    Rm {
        /// Its id in `lb alerts`, like d1.
        device: String,
    },
}

const NONE: &str = "No device gets alerts. Turn them on in the ⋯ menu of the page on your phone: docs/web.md, \
                    \"Alerts on the phone\".";

fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .unwrap_or("?")
}

/// The list for people to read. `now`: Unix seconds.
fn list(res: &Value, now: f64) -> String {
    let all = res.get("devices").and_then(Value::as_array);
    let mut out = String::new();
    for d in all.into_iter().flatten() {
        let says = match d.get("details").and_then(Value::as_bool) {
            Some(true) => "which pane waits and what it asks",
            _ => "which pane waits",
        };
        let _ = write!(
            out,
            "{:<4} {:<12} encrypted, through {}: {says}",
            text(d, "id"),
            text(d, "name"),
            text(d, "service")
        );
        if let Some(last) = d.get("last").filter(|l| l.is_object()) {
            let at = last.get("at").and_then(Value::as_i64).unwrap_or(0);
            let ago = crate::history::ago(at.saturating_mul(1000), now);
            let _ = match last.get("error").and_then(Value::as_str) {
                Some(e) => write!(out, "\n     the last one did not go out, {ago}: {e}"),
                None => write!(out, "; the last one {ago}"),
            };
        }
        out.push('\n');
    }
    if out.is_empty() {
        return NONE.into();
    }
    out.truncate(out.trim_end().len());
    out
}

pub fn run(ctx: &Ctx, cmd: AlertsCmd) -> Result<i32> {
    match cmd {
        AlertsCmd::Ls => {
            let res = ctx.call("push.status", json!({}))?;
            let shown = clean_value(&res);
            ctx.out(&res, || list(&shown, crate::history::now_s()))?;
        }
        AlertsCmd::Test { device } => {
            let res = ctx.call("push.test", json!({ "device": device }))?;
            let shown = clean_value(&res["device"]);
            ctx.out(&res, || {
                format!(
                    "{} took the alert for {}",
                    text(&shown, "service"),
                    text(&shown, "id")
                )
            })?;
        }
        AlertsCmd::Rm { device } => {
            let res = ctx.call("push.unsubscribe", json!({ "device": device }))?;
            let shown = clean_value(&res["device"]);
            ctx.out(&res, || {
                format!("{} gets no more alerts", text(&shown, "id"))
            })?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_says_what_goes_where() {
        assert_eq!(list(&json!({ "devices": [] }), 0.0), NONE);
        let d = json!({ "devices": [
            { "id": "d1", "name": "iPhone", "service": "Apple", "details": false, "last": { "at": 940 } },
            { "id": "d2", "name": "Android", "service": "Google", "details": true,
              "last": { "at": 880, "error": "fcm.googleapis.com: no answer" } },
            { "id": "d3", "name": "Mac", "service": "Mozilla", "details": false, "last": null },
        ] });
        assert_eq!(
            list(&d, 1000.0),
            "d1   iPhone       encrypted, through Apple: which pane waits; the last one 1m ago\n\
             d2   Android      encrypted, through Google: which pane waits and what it asks\n     \
             the last one did not go out, 2m ago: fcm.googleapis.com: no answer\n\
             d3   Mac          encrypted, through Mozilla: which pane waits"
        );
    }
}
