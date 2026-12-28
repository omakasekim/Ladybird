//! Agents that are typed into a shell, as most people start them. However that is done, the pane has the agent
//! a moment later, with the right state from then on, and is a shell again when the agent has ended. The
//! programs are stand-ins ([`StandIns`]), the shells and the server are real.

mod common;

use common::*;
use lb_common::standins::{self, StandIns, shells};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

struct World {
    srv: Server,
    its: StandIns,
    home: Home,
    shell: &'static str,
}

impl World {
    fn new(shell: &'static str, integration: bool) -> World {
        let home = Home::new("typed");
        let its = StandIns::new(&home.dir.join("user")).unwrap();
        std::fs::write(
            home.dir.join("init.lua"),
            format!("ladybird.set {{ shell_integration = {integration} }}\n"),
        )
        .unwrap();
        let srv = World::serve(&home, shell);
        World {
            srv,
            its,
            home,
            shell,
        }
    }

    fn serve(home: &Home, shell: &str) -> Server {
        let env = [("PATH", Some(standins::PATH)), ("SHELL", Some(shell))];
        Server::start_env(home, &[], &env)
    }

    /// A pane with a shell that has said itself that it finds the stand-ins.
    fn pane(&self, c: &mut Client) -> String {
        let r = c.call("session.create", json!({}));
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        for name in standins::AGENTS {
            self.asks(c, &id, name);
        }
        id
    }

    fn asks(&self, c: &mut Client, id: &str, name: &str) {
        types(c, id, &format!("command -v {name}"));
        c.wait_text(id, self.its.path(name).to_str().unwrap(), 20);
    }
}

fn types(c: &mut Client, id: &str, line: &str) {
    c.call(
        "pane.input",
        json!({ "target": id, "data": format!("{line}\r") }),
    );
}

fn pane_of(c: &mut Client, id: &str) -> Value {
    c.call("state.get", json!({}))["panes"][id].clone()
}

/// Waits until the pane is as `is` says, and returns it.
fn until(c: &mut Client, id: &str, what: &str, is: impl Fn(&Value) -> bool) -> Value {
    let t = Instant::now();
    loop {
        let p = pane_of(c, id);
        if is(&p) {
            return p;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{id}: not {what}: {p}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn state(p: &Value) -> &str {
    p["status"]["state"].as_str().unwrap()
}

/// The ways to start an agent, all in one line: by its name and path, behind an alias and functions, scripts
/// that become it or have it as a child, a shim that takes its time, `npx`, and an interpreter.
fn ways(its: &StandIns) -> Vec<String> {
    its.add("become", "#!/bin/sh\nexec claude \"$@\"\n")
        .unwrap();
    its.add("has", "#!/bin/sh\nclaude \"$@\"\necho bye\n")
        .unwrap();
    its.add("shim", "#!/bin/bash\nsleep 0.4\nexec claude \"$@\"\n")
        .unwrap();
    its.add(
        "npx",
        "#!/bin/bash\nexec -a \"npm exec $1\" /bin/bash -c '/bin/sh -c \"$1; true\"; true' x \"$@\"\n",
    )
    .unwrap();
    its.add(
        "node-claude",
        &format!(
            "#!/bin/bash\nexec -a node /bin/bash '{}' \"$@\"\n",
            its.script("claude").display()
        ),
    )
    .unwrap();
    [
        "claude",
        &format!("'{}'", its.path("claude").display()),
        "alias again='claude --continue'\ragain",
        "eval 'cf() { claude; }'; cf",
        "eval 'cs() { (cd /tmp && claude; true); }'; cs",
        "become",
        "has",
        "shim",
        "npx claude",
        "node-claude",
        "env WORK=1 claude",
        "sleep 1; claude",
    ]
    .map(String::from)
    .to_vec()
}

/// One pane for each way, all at once: known, at rest, working, done, asking, answered, ended.
fn all_ways(shell: &'static str, integration: bool) {
    let w = World::new(shell, integration);
    let mut c = w.srv.client();
    let mut panes = Vec::new();
    for way in ways(&w.its) {
        // `sh`-like functions and aliases on one line are nothing that fish knows.
        if shell.ends_with("fish") && (way.starts_with("eval") || way.starts_with("alias")) {
            continue;
        }
        panes.push((w.pane(&mut c), way));
    }
    for (id, way) in &panes {
        types(&mut c, id, way);
    }
    let t = Instant::now();
    for (id, way) in &panes {
        until(&mut c, id, way, |p| p["agent"] == "claude");
    }
    eprintln!(
        "{shell}, integration {integration}: all known after {:?}",
        t.elapsed()
    );
    for (id, way) in &panes {
        c.wait_text(id, "in claude", 20);
        // It waits for its first task. Nobody has looked, and there is nothing new to see.
        let p = until(&mut c, id, way, |p| state(p) != "working");
        assert!(matches!(state(&p), "done" | "idle"), "{way}: {p}");
    }
    for (id, _) in &panes {
        types(&mut c, id, "one");
    }
    for (id, way) in &panes {
        until(&mut c, id, way, |p| state(p) == "working");
    }
    for (id, way) in &panes {
        c.wait_text(id, "finished one", 20);
        let p = until(&mut c, id, way, |p| state(p) == "done");
        assert_eq!(p["attention"]["unread"], true, "{way}: {p}");
        types(&mut c, id, "ask");
    }
    for (id, way) in &panes {
        let p = until(&mut c, id, way, |p| state(p) == "waiting");
        assert_eq!(p["attention"]["need"], "approval", "{way}: {p}");
        types(&mut c, id, "1");
    }
    for (id, way) in &panes {
        c.wait_text(id, "answered 1", 20);
        until(&mut c, id, way, |p| state(p) == "done");
        types(&mut c, id, "/exit");
    }
    for (id, way) in &panes {
        let p = until(&mut c, id, way, |p| p["agent"].is_null());
        assert_ne!(state(&p), "waiting", "{way}: {p}");
        if integration {
            until(&mut c, id, way, |p| p["attention"]["need"] == "prompt");
        }
    }
}

#[test]
fn an_agent_is_known_however_it_is_typed() {
    std::thread::scope(|s| {
        for shell in shells() {
            s.spawn(move || all_ways(shell, true));
        }
    });
}

#[test]
fn an_agent_is_known_without_shell_integration_too() {
    std::thread::scope(|s| {
        for shell in shells() {
            s.spawn(move || all_ways(shell, false));
        }
    });
}

/// An agent that was only started has nothing to report; one that was given something with its command line has.
/// The next one in the same line, and later in the same pane, is as good as the first.
#[test]
fn one_agent_after_another() {
    for shell in shells() {
        let w = World::new(shell, true);
        let mut c = w.srv.client();
        let id = w.pane(&mut c);
        types(&mut c, &id, "claude; codex 'Fix the tests'; sleep 2");
        until(&mut c, &id, "claude", |p| p["agent"] == "claude");
        let p = until(&mut c, &id, "at rest", |p| state(p) == "done");
        assert!(p["attention"].get("unread").is_none(), "{shell}: {p}");
        types(&mut c, &id, "/exit");
        until(&mut c, &id, "codex", |p| p["agent"] == "codex");
        let p = until(&mut c, &id, "done", |p| state(p) == "done");
        assert_eq!(p["attention"]["unread"], true, "{shell}: {p}");
        types(&mut c, &id, "/exit");
        // The rest of the line is a command like any other, then the shell is back.
        let p = until(&mut c, &id, "no agent", |p| p["agent"].is_null());
        assert_eq!(state(&p), "working", "{shell}: {p}");
        until(&mut c, &id, "a prompt", |p| {
            p["attention"]["need"] == "prompt"
        });

        types(&mut c, &id, "claude");
        until(&mut c, &id, "claude again", |p| {
            p["agent"] == "claude" && state(p) == "done"
        });
        types(&mut c, &id, "/exit");
        until(&mut c, &id, "a shell again", |p| p["agent"].is_null());
    }
}

/// Waits until every process of the agent in the shell of pane `p` has stopped. The shell is back as soon as the first
/// one has. On Linux another one that was reading a line still takes the next one that is typed before it stops: the
/// kernel looks for input before it looks for the signal, and no terminal can change that. Other systems look for the
/// signal first, so there is nothing to wait for. (The sandbox of the gate on macOS would not let ps start either.)
fn has_stopped(p: &Value) {
    if !cfg!(target_os = "linux") {
        return;
    }
    let shell = p["pid"].to_string();
    let t = Instant::now();
    loop {
        let ps = std::process::Command::new("/bin/ps")
            .args(["-axo", "ppid=,pgid=,stat="])
            .output()
            .unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout);
        let rows: Vec<Vec<&str>> = ps.lines().map(|l| l.split_whitespace().collect()).collect();
        let stopped = |r: &[&str]| r.len() == 3 && r[2].starts_with('T');
        let agent = rows.iter().find(|r| stopped(r) && r[0] == shell);
        if agent.is_some_and(|a| {
            rows.iter()
                .filter(|r| r.get(1) == a.get(1))
                .all(|r| stopped(r))
        }) {
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not stopped: {p}\n{ps}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// ctrl+z, and an agent that reads the key itself and stops itself: neither finished nor failed, and no agent is
/// at the shell's prompt. `fg` brings it back.
#[test]
fn an_agent_that_is_put_aside_comes_back() {
    for shell in shells() {
        let w = World::new(shell, true);
        let mut c = w.srv.client();
        let id = w.pane(&mut c);
        types(&mut c, &id, "claude");
        until(&mut c, &id, "at rest", |p| {
            p["agent"] == "claude" && state(p) == "done"
        });
        for aside in ["\x1a", "/stop\r"] {
            c.call("pane.input", json!({ "target": id, "data": aside }));
            // The very first look that shows the prompt shows the rest as well: no pause between looks.
            let t = Instant::now();
            let p = loop {
                let p = pane_of(&mut c, &id);
                if p["agent"].is_null() && p["attention"]["need"] == "prompt" {
                    break p;
                }
                assert!(
                    t.elapsed() < Duration::from_secs(20),
                    "{shell} {aside:?}: {p}"
                );
            };
            assert_eq!(state(&p), "idle", "{shell} {aside:?}: {p}");
            assert!(p["attention"].get("finished").is_none(), "{shell}: {p}");
            assert!(p["attention"].get("unread").is_none(), "{shell}: {p}");
            has_stopped(&p);
            types(&mut c, &id, "echo in between");
            until(&mut c, &id, "after a command", |p| {
                state(p) == "done" && p["attention"]["finished"] == 0
            });
            types(&mut c, &id, "fg");
            until(&mut c, &id, "back", |p| p["agent"] == "claude");
            types(&mut c, &id, "more");
            until(&mut c, &id, "at work", |p| state(p) == "working");
            until(&mut c, &id, "done", |p| state(p) == "done");
        }
        types(&mut c, &id, "/exit");
        until(&mut c, &id, "a shell again", |p| p["agent"].is_null());
    }
}

/// What only gives an answer is an agent too, but it has not finished because it is quiet for a while.
#[test]
fn an_agent_that_answers_once_works_until_it_ends() {
    let w = World::new(shells()[0], true);
    let mut c = w.srv.client();
    let id = w.pane(&mut c);
    types(&mut c, &id, "claude -p 'What is new?'");
    until(&mut c, &id, "claude", |p| p["agent"] == "claude");
    let t = Instant::now();
    loop {
        let p = pane_of(&mut c, &id);
        if p["agent"].is_null() {
            // The shell says a moment later that its command has ended.
            until(&mut c, &id, "done", |p| {
                state(p) == "done" && p["attention"]["finished"] == 0
            });
            break;
        }
        assert!(
            state(&p) == "working" || !p["attention"]["finished"].is_null(),
            "{p}"
        );
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "it does not end: {p}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(t.elapsed() > Duration::from_secs(5), "{:?}", t.elapsed());
}

/// Its name is in the command line of many a program that is no agent. npm writes its own title over it.
#[test]
fn what_is_about_an_agent_is_none() {
    let lines = [
        "vim claude.md",
        "tail -f claude.log",
        "git log -- claude",
        "npm install @anthropic-ai/claude-code",
        "node-tool claude",
    ];
    for integration in [true, false] {
        let w = World::new(shells()[0], integration);
        let quiet = "for i in 1 2 3 4 5 6; do echo \"line $i\"; sleep 0.5; done; echo over";
        for name in ["vim", "tail", "git"] {
            let script = format!("#!/bin/bash\nexec -a {name} /bin/bash -c '{quiet}' \"$@\"\n");
            w.its.add(name, &script).unwrap();
        }
        let npm = format!("#!/bin/bash\nexec -a \"npm $*\" /bin/bash -c '{quiet}'\n");
        w.its.add("npm", &npm).unwrap();
        // Something that is worked on in a folder with such a name, as a child of its script.
        let node = w.its.path("../claude-code-tools/bin/tool");
        std::fs::create_dir_all(node.parent().unwrap()).unwrap();
        std::fs::write(&node, format!("{quiet}\n")).unwrap();
        let child = format!(
            "#!/bin/bash\n(exec -a node /bin/bash '{}' \"$@\")\ntrue\n",
            node.display()
        );
        w.its.add("node-tool", &child).unwrap();

        let mut c = w.srv.client();
        let panes = lines.map(|line| {
            let id = w.pane(&mut c);
            w.asks(&mut c, &id, line.split(' ').next().unwrap());
            (id, line)
        });
        for (id, line) in &panes {
            types(&mut c, id, line);
        }
        let t = Instant::now();
        let mut left: Vec<_> = panes.iter().collect();
        while !left.is_empty() {
            let all = c.call("state.get", json!({}))["panes"].clone();
            for (id, line) in &panes {
                assert!(all[id]["agent"].is_null(), "{line}: {}", all[id]);
            }
            left.retain(|(id, _)| {
                let r = c.call("pane.capture", json!({ "target": id }));
                !r["text"].as_str().unwrap().contains("over")
            });
            assert!(t.elapsed() < Duration::from_secs(30), "{left:?}");
            std::thread::sleep(Duration::from_millis(40));
        }
        assert!(t.elapsed() > Duration::from_secs(2), "they were not there");
    }
}

/// The agent has ended with the server. The shell that is there instead is none, as long as nobody types it
/// again (conversations.rs).
#[test]
fn after_a_restart_the_shell_is_a_shell() {
    let mut w = World::new(shells()[0], false);
    let mut c = w.srv.client();
    let id = w.pane(&mut c);
    let rests = |p: &Value| p["agent"] == "claude" && state(p) != "working";
    types(&mut c, &id, "claude");
    until(&mut c, &id, "at rest", rests);
    drop(c);
    w.srv.stop();
    w.srv = World::serve(&w.home, w.shell);
    let mut c = w.srv.client();
    let p = pane_of(&mut c, &id);
    assert!(p["agent"].is_null() && state(&p) == "idle", "{p}");
    w.asks(&mut c, &id, "claude");
    types(&mut c, &id, "claude");
    until(&mut c, &id, "at rest", rests);
    // The same when only the pane starts again.
    let r = c.call("pane.restart", json!({ "target": id }));
    assert!(r["pane"]["agent"].is_null(), "{r}");
}
