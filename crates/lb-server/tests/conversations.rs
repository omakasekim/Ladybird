//! After a restart every agent is back in its own conversation, and none is opened by two panes
//! (docs/sessions.md, "Agents and their conversations"). The agents are stand-ins that keep and
//! choose conversations as the real programs document it (fixtures/agent.sh).
#![cfg(unix)]

mod common;

use common::*;
use lb_common::standins::{self, StandIns};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct World {
    home: Home,
    srv: Option<Server>,
}

/// A line of the stand-ins' diary: pane, `open` / `asks` / `copy`, conversation.
type Line = (String, String, String);

impl World {
    fn new(name: &str) -> World {
        let home = Home::new(name);
        let user = home.dir.join("user");
        for dir in ["proj", "other"] {
            std::fs::create_dir_all(user.join(dir)).unwrap();
        }
        let its = StandIns::new(&user).unwrap();
        for agent in standins::AGENTS {
            its.add(agent, include_str!("fixtures/agent.sh")).unwrap();
        }
        let mut w = World { home, srv: None };
        w.start();
        w
    }

    /// The stand-ins are the only agents that can be found, whatever this computer has.
    fn start(&mut self) {
        let path = format!("{}:{}", self.user("bin").display(), standins::PATH);
        self.srv = Some(Server::start_env(
            &self.home,
            &[],
            &[("PATH", Some(&path)), ("ZDOTDIR", None)],
        ));
    }

    fn user(&self, dir: &str) -> PathBuf {
        self.home.dir.join("user").join(dir)
    }

    fn client(&self) -> Client {
        self.srv.as_ref().unwrap().client()
    }

    /// Stop the server and start it again. The diary begins anew.
    fn restart(&mut self) -> Client {
        self.srv.take().unwrap().stop();
        let _ = std::fs::remove_file(self.user("opened"));
        self.start();
        self.client()
    }

    fn diary(&self) -> Vec<Line> {
        let text = std::fs::read_to_string(self.user("opened")).unwrap_or_default();
        let line = |l: &str| {
            let mut w = l.splitn(3, ' ').map(String::from);
            Some((w.next()?, w.next()?, w.next()?))
        };
        text.lines().filter_map(line).collect()
    }

    /// The diary once it has `n` lines, and what each pane had opened then. No conversation may be
    /// opened by two.
    fn opened(&self, n: usize) -> BTreeMap<String, String> {
        let t = Instant::now();
        while self.diary().len() < n {
            let so_far = self.diary();
            assert!(t.elapsed() < Duration::from_secs(20), "only {so_far:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
        // Whoever comes too late to be wrong would not be seen.
        std::thread::sleep(Duration::from_millis(300));
        let diary = self.diary();
        assert_eq!(diary.len(), n, "{diary:?}");
        let mut out = BTreeMap::new();
        for (pane, what, which) in &diary {
            if what == "open" {
                let twice = out.iter().find(|(p, c)| *c == which && *p != pane);
                assert!(twice.is_none(), "opened twice: {diary:?}");
                out.insert(pane.clone(), which.clone());
            }
        }
        out
    }

    /// Run `command` in `dir` in a pane of its own and say `messages`.
    fn agent(&self, c: &mut Client, dir: &str, command: &[&str], messages: &[&str]) -> String {
        let mut argv = vec![self.user("bin").join(command[0]).display().to_string()];
        argv.extend(command[1..].iter().map(|s| s.to_string()));
        let r = c.call(
            "run",
            json!({ "command": argv, "cwd": self.user(dir), "split": "tab" }),
        );
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        if !command.contains(&"-p") {
            c.wait_text(&id, &format!("in {}-", command[0]), 20);
        }
        for m in messages {
            say(c, &id, m);
            c.wait_text(&id, &format!("heard {m}"), 20);
        }
        id
    }
}

fn say(c: &mut Client, pane: &str, text: &str) {
    c.call(
        "pane.input",
        json!({ "target": pane, "data": format!("{text}\r") }),
    );
}

fn pane(c: &mut Client, id: &str) -> Value {
    c.call("state.get", json!({}))["panes"][id].clone()
}

/// Wait until the pane is as `is` says, and return it.
fn until(c: &mut Client, id: &str, what: &str, is: impl Fn(&Value) -> bool) -> Value {
    let t = Instant::now();
    loop {
        let p = pane(c, id);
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

/// The command of a pane without the folder of its program.
fn command(c: &mut Client, id: &str) -> String {
    let p = pane(c, id);
    let words: Vec<&str> = p["command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap())
        .map(|w| w.rsplit("/bin/").next().unwrap())
        .collect();
    words.join(" ")
}

/// Wait until the pane waits for the user to choose a conversation, as `attention.list` has it.
fn asks(c: &mut Client, id: &str) {
    let t = Instant::now();
    loop {
        let r = c.call("attention.list", json!({}));
        let listed = r["panes"]
            .as_array()
            .unwrap_or_else(|| panic!("{r}"))
            .iter()
            .find(|i| i["pane"] == id)
            .cloned();
        if let Some(i) = &listed
            && i["reason"] == lb_proto::model::WHICH
        {
            return;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "{listed:?} in {r}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn two_of_claude_in_a_folder_are_back_in_their_own() {
    let mut w = World::new("cv-two");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["fix the login"]);
    let b = w.agent(
        &mut c,
        "proj",
        &["claude"],
        &["write the tests", "all of them"],
    );
    let before = w.opened(2);
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(2), before);
    assert_eq!(command(&mut c, &a), "claude --resume fix the login");
    assert_eq!(command(&mut c, &b), "claude --resume write the tests");
    c.wait_text(
        &a,
        &format!(
            "Claude was open in this folder in {b} too. This pane goes on with \"fix the login\"."
        ),
        10,
    );
    // Once more, from what the last start has left.
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(2), before);
    // And a restart of one of them, while the other works.
    c.call("pane.restart", json!({ "target": a }));
    assert_eq!(w.opened(3), before);
}

#[test]
fn who_is_alone_goes_on_with_the_newest() {
    let mut w = World::new("cv-alone");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    let b = w.agent(&mut c, "other", &["claude"], &["two"]);
    let x = w.agent(&mut c, "proj", &["codex"], &["three"]);
    let before = w.opened(3);
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(3), before);
    assert_eq!(command(&mut c, &a), "claude --continue");
    assert_eq!(command(&mut c, &b), "claude --continue");
    assert_eq!(command(&mut c, &x), "codex resume --last");
    // There is nothing to explain.
    let text = c.call("pane.capture", json!({ "target": a, "scrollback": true }));
    assert!(!text["text"].as_str().unwrap().contains("in this folder"));
}

/// Codex shows no title, so which conversation belongs where is not known. It is asked for, and
/// the user sees where.
#[test]
fn who_is_not_known_is_asked() {
    let mut w = World::new("cv-asks");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["codex"], &["one"]);
    let b = w.agent(&mut c, "proj", &["codex"], &["two"]);
    let before = w.opened(2);
    drop(c);
    let mut c = w.restart();
    assert!(w.opened(2).is_empty(), "{:?}", w.diary());
    for (id, other) in [(&a, &b), (&b, &a)] {
        assert_eq!(command(&mut c, id), "codex resume");
        asks(&mut c, id);
        c.wait_text(
            id,
            &format!("Codex was open in this folder in {other} too"),
            10,
        );
        c.wait_text(id, "is not known. Choose it from the list.", 10);
    }
    for id in [&a, &b] {
        say(&mut c, id, &before[id]);
    }
    assert_eq!(w.opened(4), before);
    until(&mut c, &a, "content", |p| p["status"]["state"] != "waiting");
}

/// Two conversations of the same title: neither is guessed.
#[test]
fn a_title_that_two_have_is_no_answer() {
    let mut w = World::new("cv-title");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["fix the login"]);
    let b = w.agent(&mut c, "proj", &["claude"], &["fix the login"]);
    let d = w.agent(&mut c, "proj", &["claude"], &["write the tests"]);
    let before = w.opened(3);
    drop(c);
    let mut c = w.restart();
    let now = w.opened(3);
    assert_eq!(now.len(), 1);
    assert_eq!(now[&d], before[&d]);
    for id in [&a, &b] {
        assert_eq!(command(&mut c, id), "claude --resume");
        asks(&mut c, id);
        c.wait_text(id, "Its title was \"fix the login\". Choose it", 10);
    }
}

/// `claude --resume X` in two panes, or a hook that said so.
#[test]
fn a_conversation_that_two_panes_name_goes_to_one() {
    let mut w = World::new("cv-same");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    let which = w.opened(1)[&a].clone();
    c.call("pane.close", json!({ "target": a }));
    let claude = w.user("bin/claude").display().to_string();
    let run = |c: &mut Client| {
        let r = c.call(
            "run",
            json!({ "command": [claude], "resume": [claude, "--resume", which, "--model", "x"],
                    "cwd": w.user("proj"), "split": "tab" }),
        );
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        c.wait_text(&id, "in claude-", 20);
        id
    };
    let (a, b) = (run(&mut c), run(&mut c));
    drop(c);
    let mut c = w.restart();
    let now = w.opened(2);
    assert_eq!(now, BTreeMap::from([(a.clone(), which.clone())]));
    assert_eq!(
        command(&mut c, &a),
        format!("claude --resume {which} --model x")
    );
    assert_eq!(command(&mut c, &b), "claude --model x --resume");
    asks(&mut c, &b);
    c.wait_text(
        &b,
        &format!("{a} goes on with the conversation this pane had. Choose it from the list."),
        10,
    );
}

/// The program is the one that ran, with those of its options that still hold.
#[test]
fn options_come_back_and_the_first_message_does_not() {
    let mut w = World::new("cv-options");
    let mut c = w.client();
    let a = w.agent(
        &mut c,
        "proj",
        &[
            "claude",
            "--model",
            "x",
            "--mcp-config",
            "m.json",
            "--verbose",
            "--new-in-2027",
            "go",
        ],
        &[],
    );
    c.wait_text(&a, "heard go", 20);
    let before = w.opened(1);
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(1), before);
    assert_eq!(
        command(&mut c, &a),
        "claude --mcp-config m.json --verbose --continue"
    );
    let own = w.user("bin/claude").display().to_string();
    assert_eq!(pane(&mut c, &a)["command"][0], own);
}

/// `claude -p` answers and ends: that is no conversation to go on with, and none to share.
#[test]
fn a_question_on_the_side_is_no_conversation() {
    let mut w = World::new("cv-print");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    let before = w.opened(1);
    let p = w.agent(&mut c, "proj", &["claude", "-p", "--continue"], &[]);
    c.wait_text(&p, "in claude-", 20);
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(1), before);
    assert_eq!(command(&mut c, &a), "claude --continue");
    c.wait_text(&p, "(was running: ", 10);
    assert_eq!(pane(&mut c, &p)["agent"], Value::Null);
}

/// Nothing was said before the restart, so there is nothing to go on with. The pane does not end
/// with the agent's error.
#[test]
fn where_nothing_was_said_a_new_conversation_starts() {
    let mut w = World::new("cv-empty");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude", "--verbose"], &[]);
    drop(c);
    let mut c = w.restart();
    c.wait_text(&a, "No conversation found to continue", 20);
    c.wait_text(&a, "a new conversation starts", 20);
    assert_eq!(w.opened(1).len(), 1);
    let p = pane(&mut c, &a);
    assert_eq!(command(&mut c, &a), "claude --verbose");
    assert_eq!(p["exit_code"], Value::Null, "{p}");
    say(&mut c, &a, "hello");
    c.wait_text(&a, "heard hello", 20);
}

/// Somebody has ended it, so it is not one that found nothing.
#[test]
fn an_agent_that_is_killed_is_not_started_again() {
    let mut w = World::new("cv-killed");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    drop(c);
    let mut c = w.restart();
    w.opened(1);
    let pid = pane(&mut c, &a)["pid"].as_i64().unwrap() as i32;
    // SAFETY: a plain system call, for a program of this test.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    until(&mut c, &a, "ended", |p| p["status"]["state"] == "failed");
    w.opened(1);
}

/// The program ends with an error each time. It is started once more, not for ever.
#[test]
fn a_program_that_cannot_start_is_not_started_over_and_over() {
    let mut w = World::new("cv-broken");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    let script = w.user("bin/claude");
    std::fs::write(
        &script,
        "#!/bin/sh\necho started >>\"$HOME/starts\"\nexit 9\n",
    )
    .unwrap();
    drop(c);
    let mut c = w.restart();
    let t = Instant::now();
    while pane(&mut c, &a)["exit_code"] != 9 {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{}",
            pane(&mut c, &a)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let starts = std::fs::read_to_string(w.user("starts")).unwrap();
    assert_eq!(starts.lines().count(), 2);
    assert_eq!(pane(&mut c, &a)["status"]["state"], "failed");
}

/// A fork is a copy of the pane's own conversation, not of the newest one in the folder, and never
/// the conversation itself.
#[test]
fn a_fork_copies_the_conversation_of_its_pane() {
    let w = World::new("cv-fork");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude", "--verbose"], &["one"]);
    let x = w.agent(&mut c, "proj", &["codex"], &["two"]);
    let had = w.opened(2);
    let fork = |c: &mut Client, of: &str, lines: usize| {
        let r = c.call("pane.fork", json!({ "target": of }));
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        w.opened(lines);
        let copied = w
            .diary()
            .into_iter()
            .find(|(p, what, _)| *p == id && what == "copy");
        (id, copied.map(|c| c.2))
    };
    // Alone in the folder: the newest.
    let (f, copied) = fork(&mut c, &a, 4);
    assert_eq!(copied.as_ref(), Some(&had[&a]));
    assert_eq!(
        command(&mut c, &f),
        "claude --verbose --continue --fork-session"
    );
    let (g, copied) = fork(&mut c, &x, 6);
    assert_eq!(copied.as_ref(), Some(&had[&x]));
    assert_eq!(command(&mut c, &g), "codex fork --last");
    // The fork has a conversation of its own by now, and works in it.
    say(&mut c, &f, "three");
    c.wait_text(&f, "heard three", 20);
    // Its title is that of the first, so which one to copy is asked.
    let (h, copied) = fork(&mut c, &a, 7);
    assert_eq!(copied, None);
    assert_eq!(
        command(&mut c, &h),
        "claude --verbose --resume --fork-session"
    );
    asks(&mut c, &h);
    c.wait_text(&h, "Choose the one to copy from the list.", 10);
}

/// A saved layout or an exported session names conversations. While they are open they are not
/// opened again; afterwards each pane has its own back.
#[test]
fn a_layout_and_an_import_open_nothing_twice() {
    let mut w = World::new("cv-layout");
    let mut c = w.client();
    let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
    let b = w.agent(&mut c, "proj", &["claude"], &["two"]);
    let before = w.opened(2);
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(2), before);
    c.call("layout.save", json!({ "name": "work" }));
    let doc = c.call("session.export", json!({}));
    let load = |c: &mut Client, name: &str| {
        let how = json!({ "name": "work", "session_name": name, "run": true });
        let r = c.call("layout.load", how);
        assert_eq!(r["failed"], json!([]), "{r}");
        let ids = r["panes"].as_array().unwrap().iter();
        ids.map(|p| p.as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let new = load(&mut c, "second");
    assert_eq!(new.len(), 2);
    assert_eq!(w.opened(4), before);
    for (id, other) in new.iter().zip([&a, &b]) {
        asks(&mut c, id);
        let why = format!("{other} goes on with the conversation this pane had.");
        c.wait_text(id, &why, 10);
    }
    let r = c.call("session.import", json!({ "doc": doc, "run": true }));
    assert_eq!(r["failed"], json!([]), "{r}");
    assert_eq!(w.opened(6), before);

    for id in [&a, &b].into_iter().chain(&new) {
        c.call("pane.close", json!({ "target": id }));
    }
    let imported = c.call("state.get", json!({}))["panes"].clone();
    for id in imported.as_object().unwrap().keys() {
        c.call("pane.close", json!({ "target": id }));
    }
    std::fs::remove_file(w.user("opened")).unwrap();
    let new = load(&mut c, "third");
    let now = w.opened(2);
    assert_eq!(now[&new[0]], before[&a]);
    assert_eq!(now[&new[1]], before[&b]);
}
