//! `lb server restart`: the installed server takes over from the running one, and nothing that runs in a pane
//! ends (docs/sessions.md). Also what to say about a server that cannot do that.

use crate::conn::{Conn, ServerError};
use crate::{Ctx, home};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long to look for the server again when the change has cut the way to it.
const BACK: Duration = Duration::from_secs(40);

/// What to do about a server that is older than this `lb`. `info`: its `server.info`.
pub fn how_to_upgrade(info: &Value) -> &'static str {
    if info["hands_over"] == true {
        "Upgrade it with `lb server restart`: everything goes on running"
    } else {
        "Restart it to upgrade: lb kill-server, then any lb command. Sessions, layouts and scrollback are \
         kept; running programs are stopped"
    }
}

/// The server that belongs to this `lb`, as a whole path.
fn installed() -> Result<PathBuf> {
    let p = home::find_sibling("ladybirdd");
    if p.is_absolute() {
        return Ok(p);
    }
    let dirs = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&dirs)
        .map(|d| d.join(&p))
        .find(|p| p.is_absolute() && p.is_file())
        .context("ladybirdd is not next to this lb and not in PATH: name it with --program")
}

pub fn run(ctx: &Ctx, program: Option<&Path>) -> Result<i32> {
    let Some(mut c) = ctx.connect_existing()? else {
        bail!("the server is not running. To start the installed one, run `lb server start`");
    };
    let info = c.call("server.info", json!({}))?;
    let version = info["version"].as_str().unwrap_or("?").to_string();
    if info["hands_over"] != true {
        bail!(
            "the running server is ladybirdd {version}, and that one cannot be replaced while programs run{}. \
             What it can do: `lb kill-server`, then any lb command. Sessions, layouts and scrollback are kept, \
             agents get their conversations back, and everything else that runs in a pane ends",
            if cfg!(windows) {
                " (Windows has no way for that)"
            } else {
                ""
            }
        );
    }
    let mut p = json!({});
    match program {
        Some(f) if ctx.remote().is_none() => {
            let f = std::path::absolute(f)?;
            p["program"] = json!(f.to_str().context("the path is not UTF-8")?);
        }
        // A path on the other computer.
        Some(f) => p["program"] = json!(f.to_str().context("the path is not UTF-8")?),
        None if ctx.remote().is_none() => {
            let f = installed()?;
            p["program"] = json!(f.to_str().context("the path is not UTF-8")?);
        }
        // The one that the server was started from, which an update has replaced there.
        None => {}
    }
    let done = match c.call("server.restart", p) {
        Ok(v) => v,
        // Over the web port the way to the server ends with the old program.
        Err(e) if ctx.remote().is_some() && !e.is::<ServerError>() => {
            drop(c);
            found_again(ctx, restarts(&info), &e)?
        }
        Err(e) => return Err(e),
    };
    ctx.out(&done, || said(&done))?;
    Ok(0)
}

/// How often one server went on for another, up to now.
fn restarts(info: &Value) -> u64 {
    info["last_restart"]["number"].as_u64().unwrap_or(0)
}

/// Ask at the same address how it ended. `before`: [`restarts`] before that. `lost`: why nobody has said it.
fn found_again(ctx: &Ctx, before: u64, lost: &anyhow::Error) -> Result<Value> {
    let until = Instant::now() + BACK;
    loop {
        let info = ctx.connect_existing().and_then(|c| {
            let mut c: Conn = c.context("not there")?;
            c.call("server.info", json!({}))
        });
        match info {
            Ok(i) if restarts(&i) > before => {
                let done = &i["last_restart"];
                return match done["error"].as_str() {
                    Some(e) => bail!("{e}"),
                    None => Ok(done.clone()),
                };
            }
            // It may still be trying the new program.
            r if Instant::now() > until => {
                r.with_context(|| format!("{lost:#}"))?;
                bail!("{lost:#}, and the server is still the one that it was: try again");
            }
            _ => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn said(done: &Value) -> String {
    let (now, before) = (done["version"].as_str(), done["before"].as_str());
    let now = now.unwrap_or("?");
    let mut s = match before {
        Some(b) if b != now => format!("ladybirdd {now} took over from {b}"),
        _ => format!("ladybirdd {now} started again"),
    };
    if let (Some(n), Some(ms)) = (done["panes"].as_u64(), done["paused_ms"].as_u64()) {
        let panes = if n == 1 { "pane" } else { "panes" };
        s.push_str(&format!("; {n} {panes} went on after {ms} ms"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said() {
        let v = json!({ "version": "2.0.1", "before": "2.0.0", "panes": 7, "paused_ms": 43 });
        assert_eq!(
            said(&v),
            "ladybirdd 2.0.1 took over from 2.0.0; 7 panes went on after 43 ms"
        );
        let v = json!({ "version": "2.0.1", "before": "2.0.1", "panes": 1, "paused_ms": 9 });
        assert_eq!(
            said(&v),
            "ladybirdd 2.0.1 started again; 1 pane went on after 9 ms"
        );
    }

    #[test]
    fn an_old_server_is_not_promised_anything() {
        assert!(how_to_upgrade(&json!({ "version": "1.0.0" })).contains("lb kill-server"));
        assert!(how_to_upgrade(&json!({ "hands_over": true })).contains("lb server restart"));
        assert!(how_to_upgrade(&json!({ "hands_over": false })).contains("programs are stopped"));
    }
}
