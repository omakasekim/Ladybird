//! The new program shows that it could take over, in a process of its own, before anything is at stake.
//!
//! It gets a document about the running server and builds everything from it that it would build then, but
//! touches nothing: no file of the home, no terminal, no connection.

use super::adopt;
use super::doc::Read;
use super::fault;
use crate::server::Server;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// `ladybirdd --rehearse`: the document is the standard input. One line of JSON says that all is well, and
/// an error says what is not.
pub fn rehearse() -> Result<(), String> {
    fault::at("rehearse");
    let read = Read::new(0)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let panes = try_all(&rt, &read)?;
    println!("{}", json!({ "panes": panes }));
    Ok(())
}

fn try_all(rt: &tokio::runtime::Runtime, read: &Read) -> Result<usize, String> {
    let doc = &read.doc;
    // Nothing can be there, so nothing is read, and an attempt to write fails.
    let nowhere = PathBuf::from("/dev/null/ladybird");
    let _in_it = rt.enter();
    let srv = Arc::new(Server::go_on_from(nowhere, doc, rt.handle().clone()));
    if let Some(t) = &doc.tls {
        crate::tls::Tls::take_over(t, read.data()).map_err(|e| format!("TLS: {e:#}"))?;
    }
    srv.shares.take_over(&doc.shares, &[]);
    srv.fleets.take_over(&doc.fleets);
    adopt::panes(&srv, read);
    let ask = |method: &str, params: Value| {
        rt.block_on(crate::api::call(&srv, None, method, params))
            .map_err(|e| format!("{method}: {}", e.message))
    };
    ask("server.info", json!({}))?;
    let state = ask("state.get", json!({}))?;
    let shown = state["panes"].as_object().map_or(0, serde_json::Map::len);
    if shown != doc.model.panes.len() {
        return Err(format!(
            "{shown} of {} panes are there",
            doc.model.panes.len()
        ));
    }
    for p in doc
        .panes
        .iter()
        .filter(|p| doc.model.panes.contains_key(&p.num))
    {
        let id = format!("p{}", p.num);
        ask("pane.capture", json!({ "target": id }))?;
        let rt = srv
            .pane_rt(p.num)
            .ok_or_else(|| format!("{id} is missing"))?;
        let (cols, rows) = {
            let g = rt.inner.lock();
            (g.term.cols(), g.term.rows())
        };
        if (cols, rows) != (p.cols, p.rows) {
            return Err(format!(
                "{id} is {cols}x{rows} and not {}x{}",
                p.cols, p.rows
            ));
        }
    }
    Ok(shown)
}
