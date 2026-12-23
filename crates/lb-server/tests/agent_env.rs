//! Every pane gets the ssh-agent a client forwards to this machine (docs/ssh.md, "Agent
//! forwarding"): new tabs, splits, commands, restarted and restored panes.
#![cfg(unix)]

mod common;

use common::{Client, Home, Server};
use serde_json::{Value, json};
use std::os::unix::net::UnixListener;

const AGENT: &str = "SSH_AUTH_SOCK";

fn pane(v: &Value) -> String {
    v.pointer("/pane/id")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("no pane in {v}"))
        .to_string()
}

/// What `SSH_AUTH_SOCK` is in the pane's shell, `none` when unset. `tag` tells runs apart.
fn agent_in(c: &mut Client, pane: &str, tag: &str) -> String {
    // The echoed command line has quotes where the output has none.
    let line = format!("echo \"{tag}\"=\"${{{AGENT}:-none}}\"=\r");
    let num: u32 = pane.trim_start_matches('p').parse().unwrap();
    c.send_input(num, line.as_bytes());
    let text = c.wait_text(pane, &format!("{tag}="), 20).replace('\n', "");
    let at = text.rfind(&format!("{tag}=")).unwrap() + tag.len() + 1;
    text[at..].split('=').next().unwrap().to_string()
}

#[test]
fn every_kind_of_pane_gets_the_forwarded_agent() {
    let home = Home::new("agentenv");
    let own_path = home.dir.join("own.sock");
    let _own = UnixListener::bind(&own_path).unwrap();
    let own = own_path.to_str().unwrap();
    let mut srv = Server::start_env(&home, &[], &[(AGENT, Some(own))]);
    let mut c = srv.client();

    // Nothing forwarded: the server's own environment.
    let first = pane(&c.call("session.create", json!({ "name": "main" })));
    assert_eq!(agent_in(&mut c, &first, "a1"), own);

    // A client forwards an agent (what lb_remote's agent_link does on this side).
    let link_path = home.dir.join("ssh-agent.sock");
    let link = link_path.to_str().unwrap();
    let live_path = home.dir.join("fwd.sock");
    let live = UnixListener::bind(&live_path).unwrap();
    std::os::unix::fs::symlink(&live_path, &link_path).unwrap();

    let tab = pane(&c.call("tab.create", json!({})));
    assert_eq!(agent_in(&mut c, &tab, "b1"), link);
    let split = pane(&c.call("pane.split", json!({ "target": tab, "direction": "right" })));
    assert_eq!(agent_in(&mut c, &split, "b2"), link);
    let run = pane(&c.call("run", json!({ "command": ["sh"], "split": "tab" })));
    assert_eq!(agent_in(&mut c, &run, "b3"), link);
    let sess = pane(&c.call("session.create", json!({ "name": "other" })));
    assert_eq!(agent_in(&mut c, &sess, "b4"), link);
    // A pane from before gets it when it is restarted.
    c.call("pane.restart", json!({ "target": first }));
    assert_eq!(agent_in(&mut c, &first, "b5"), link);
    // Whoever asks for something else gets that.
    let explicit = pane(&c.call("tab.create", json!({ "env": { AGENT: "/nowhere" } })));
    assert_eq!(agent_in(&mut c, &explicit, "b6"), "/nowhere");

    // Restored panes, with the forwarded agent still there.
    drop(c);
    srv.stop();
    let mut srv = Server::start_env(&home, &[], &[(AGENT, Some(own))]);
    let mut c = srv.client();
    assert_eq!(agent_in(&mut c, &tab, "c1"), link);
    assert_eq!(agent_in(&mut c, &split, "c2"), link);

    // The client is gone and its socket with it: the server's own agent works, so use that.
    drop(live);
    std::fs::remove_file(&live_path).unwrap();
    let t = pane(&c.call("tab.create", json!({})));
    assert_eq!(agent_in(&mut c, &t, "c3"), own);

    // Without an agent of its own the link is still right: the client may come back.
    drop(c);
    srv.stop();
    let srv = Server::start_env(&home, &[], &[(AGENT, None)]);
    let mut c = srv.client();
    let t = pane(&c.call("tab.create", json!({})));
    assert_eq!(agent_in(&mut c, &t, "d1"), link);

    // Only a link counts: anything else at that path is not ours to hand out.
    std::fs::remove_file(&link_path).unwrap();
    std::fs::write(&link_path, "x").unwrap();
    let t = pane(&c.call("tab.create", json!({})));
    assert_eq!(agent_in(&mut c, &t, "d2"), "none");
}
