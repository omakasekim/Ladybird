//! After a restart every agent is back in its own conversation, and none is opened by two panes
//! (docs/sessions.md, "Agents and their conversations"). The agents are stand-ins that keep and
//! choose conversations as the real programs document it (fixtures/agent.sh).
#![cfg(unix)]

mod common;

use common::*;
use lb_common::standins::{self, StandIns, shells};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct World {
    /// The first to go: it writes into `home` as long as it runs.
    srv: Option<Server>,
    home: Home,
    its: StandIns,
    shell: &'static str,
}

/// A line of the stand-ins' diary: pane, `open` / `asks` / `copy`, conversation.
type Line = (String, String, String);

impl World {
    fn new(name: &str) -> World {
        Self::with(name, shells()[0])
    }

    fn with(name: &str, shell: &'static str) -> World {
        let home = Home::new(name);
        let user = home.dir.join("user");
        for dir in ["proj", "other"] {
            std::fs::create_dir_all(user.join(dir)).unwrap();
        }
        let its = StandIns::new(&user).unwrap();
        for agent in standins::AGENTS {
            its.agent(agent, include_str!("fixtures/agent.sh")).unwrap();
        }
        let mut w = World {
            home,
            its,
            shell,
            srv: None,
        };
        w.start();
        w
    }

    /// The stand-ins are the only agents that can be found, whatever this computer has.
    fn start(&mut self) {
        let path = format!("{}:{}", self.user("bin").display(), standins::PATH);
        let env = [
            ("PATH", Some(path.as_str())),
            ("SHELL", Some(self.shell)),
            ("ZDOTDIR", None),
            ("CLAUDE_CONFIG_DIR", None),
            ("CODEX_HOME", None),
        ];
        self.srv = Some(Server::start_env(&self.home, &[], &env));
    }

    /// More for the files that the shells of the panes read at their start.
    fn shells_read(&self, lines: &str) {
        for file in [".zshrc", ".bashrc", ".bash_profile"] {
            let file = self.user(file);
            let text = std::fs::read_to_string(&file).unwrap() + lines + "\n";
            std::fs::write(file, text).unwrap();
        }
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
        self.start_anew()
    }

    fn start_anew(&mut self) -> Client {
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
        says(c, &id, messages);
        id
    }

    /// A tab with a shell in `dir`, which has said itself that it finds the stand-ins.
    fn shell(&self, c: &mut Client, dir: &str) -> String {
        let first = c.call("state.get", json!({}))["sessions"] == json!([]);
        let how = if first {
            "session.create"
        } else {
            "tab.create"
        };
        let r = c.call(how, json!({ "cwd": self.user(dir) }));
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        for name in standins::AGENTS {
            say(c, &id, &format!("command -v {name}"));
            c.wait_text(&id, self.its.path(name).to_str().unwrap(), 20);
        }
        id
    }

    /// Type `line` into a shell in `dir`, which starts an agent, and say `messages` to that.
    fn typed(&self, c: &mut Client, dir: &str, line: &str, messages: &[&str]) -> String {
        let id = self.shell(c, dir);
        say(c, &id, line);
        until(c, &id, line, |p| !p["agent"].is_null());
        c.wait_text(&id, "arguments:", 20);
        says(c, &id, messages);
        id
    }

    /// A signal ends the agent in the shell of `pane`, as when the computer shuts down.
    fn ends(&self, c: &mut Client, pane: &str) {
        let pid = std::fs::read_to_string(self.user(&format!("pid-{pane}"))).unwrap();
        // SAFETY: a plain system call. The agent leads a process group of its own in the shell.
        let done = unsafe { libc::kill(-pid.trim().parse::<i32>().unwrap(), libc::SIGTERM) };
        assert_eq!(done, 0);
        until(c, pane, "a shell", |p| p["agent"].is_null());
    }

    /// Nothing opens a conversation, however long one waits.
    fn stays_quiet(&self) {
        std::thread::sleep(Duration::from_millis(1500));
        assert!(self.diary().is_empty(), "{:?}", self.diary());
    }
}

fn says(c: &mut Client, pane: &str, messages: &[&str]) {
    for m in messages {
        say(c, pane, m);
        c.wait_text(pane, &format!("heard {m}"), 20);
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

/// What is on the screen of a pane and above it.
fn text(c: &mut Client, id: &str) -> String {
    let r = c.call("pane.capture", json!({ "target": id, "scrollback": true }));
    r["text"].as_str().unwrap().to_string()
}

/// What has been written since the last start of the server.
fn since_restart(c: &mut Client, id: &str) -> String {
    let text = text(c, id);
    let (_, new) = text.rsplit_once("── restored ──").unwrap();
    new.to_string()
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
    assert!(!text(&mut c, &a).contains("in this folder"));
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
    let b = w.typed(&mut c, "other", "claude", &["two"]);
    let broken = "echo \"$LADYBIRD_PANE\" >>\"$HOME/starts\"\nexit 9\n";
    w.its.agent("claude", broken).unwrap();
    drop(c);
    let mut c = w.restart();
    let starts = || std::fs::read_to_string(w.user("starts")).unwrap_or_default();
    let t = Instant::now();
    while starts().lines().count() < 4 {
        assert!(t.elapsed() < Duration::from_secs(20), "{}", starts());
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_secs(1));
    let starts = starts();
    for id in [&a, &b] {
        assert_eq!(starts.lines().filter(|l| l == id).count(), 2, "{starts}");
    }
    assert_eq!(pane(&mut c, &a)["status"]["state"], "failed");
    let p = pane(&mut c, &b);
    assert_eq!(p["attention"]["finished"], 9, "{p}");
    assert_eq!(p["agent"], Value::Null);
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

/// `test` in every shell that is here, side by side.
fn in_all_shells(test: fn(&'static str)) {
    std::thread::scope(|s| {
        for shell in shells() {
            s.spawn(move || test(shell));
        }
    });
}

/// Most people type the name of an agent into a shell. The shell starts again, and the agent is typed again.
#[test]
fn agents_in_shells_are_back_in_their_own() {
    in_all_shells(|shell| {
        let mut w = World::with("cv-typed", shell);
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude --verbose", &["fix the login"]);
        let b = w.typed(&mut c, "proj", "claude", &["write the tests", "all"]);
        let d = w.agent(&mut c, "proj", &["claude"], &["read the docs"]);
        let x = w.typed(&mut c, "proj", "codex", &["look around"]);
        let before = w.opened(4);
        for killed in [false, true, false] {
            drop(c);
            c = if killed {
                w.srv.take().unwrap().kill9();
                w.start_anew()
            } else {
                w.restart()
            };
            assert_eq!(w.opened(4), before, "{shell}, killed: {killed}");
            for (id, agent, line) in [
                (&a, "claude", "claude --verbose --resume 'fix the login'"),
                (&b, "claude", "claude --resume 'write the tests'"),
                (&x, "codex", "codex resume --last"),
            ] {
                until(&mut c, id, line, |p| p["agent"] == agent);
                assert!(since_restart(&mut c, id).contains(line), "{shell}: {line}");
                assert_eq!(pane(&mut c, id)["command"][0], shell);
            }
            assert!(command(&mut c, &d).ends_with("claude --resume read the docs"));
            // Nobody has given it anything to do, so there is nothing new to see.
            let p = until(&mut c, &a, "at rest", |p| p["status"]["state"] != "working");
            assert!(p["attention"].get("unread").is_none(), "{shell}: {p}");
        }
        // One that has ended, and a shell that is started again by itself, stay a shell.
        say(&mut c, &a, "/exit");
        until(&mut c, &a, "a shell", |p| {
            p["agent"].is_null() && p["attention"]["need"] == "prompt"
        });
        c.call("pane.restart", json!({ "target": b }));
        until(&mut c, &b, "a shell", |p| p["agent"].is_null());
        drop(c);
        let mut c = w.restart();
        let now = w.opened(2);
        assert!(now[&d] == before[&d] && now[&x] == before[&x], "{now:?}");
        for id in [&a, &b] {
            assert!(!since_restart(&mut c, id).contains("claude"), "{shell}");
        }
    });
}

/// An agent in a shell that does not know its conversation is typed so that it shows its list.
#[test]
fn an_agent_in_a_shell_asks_which_was_its_own() {
    let mut w = World::new("cv-typed-asks");
    let mut c = w.client();
    let a = w.typed(&mut c, "proj", "codex --search", &["one"]);
    let b = w.agent(&mut c, "proj", &["codex"], &["two"]);
    let before = w.opened(2);
    drop(c);
    let mut c = w.restart();
    assert!(w.opened(2).is_empty(), "{:?}", w.diary());
    asks(&mut c, &a);
    let new = since_restart(&mut c, &a);
    assert!(
        new.contains(&format!("Codex was open in this folder in {b} too")),
        "{new}"
    );
    assert!(new.contains("codex --search resume"), "{new}");
    say(&mut c, &a, &before[&a]);
    say(&mut c, &b, &before[&b]);
    assert_eq!(w.opened(4), before);
    until(&mut c, &a, "content", |p| p["status"]["state"] != "waiting");
}

/// What an alias or a function has put in front of it and behind it, its own place for its conversations, and
/// the folder it was started in.
#[test]
fn an_agent_is_typed_with_all_that_it_had() {
    in_all_shells(|shell| {
        if shell.ends_with("fish") {
            return;
        }
        let mut w = World::with("cv-typed-how", shell);
        w.shells_read("alias work='CLAUDE_CONFIG_DIR=~/work claude --verbose'");
        w.shells_read("ide() { claude --ide \"$@\"; }");
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "work --add-dir ../other", &["one"]);
        let b = w.typed(&mut c, "proj", "claude", &["two"]);
        // bash 3.2 has nothing that runs before a line in brackets, so nobody hears of it.
        let elsewhere = match shell.ends_with("bash") {
            true => "cd ../other && ide 'three and four'",
            false => "(cd ../other && ide 'three and four')",
        };
        let d = w.typed(&mut c, "proj", elsewhere, &[]);
        c.wait_text(&d, "heard three and four", 20);
        let x = w.typed(
            &mut c,
            "proj",
            "OPENAI_API_KEY=sk-ant-0123456789abcdef0123456789 codex",
            &["five"],
        );
        let before = w.opened(4);
        drop(c);
        let mut c = w.restart();
        let mut without = before.clone();
        without.remove(&x);
        assert_eq!(w.opened(3), without, "{shell}");
        let user = std::fs::canonicalize(w.user("")).unwrap();
        let user = user.display();
        for (id, line) in [
            (
                &a,
                format!(
                    "CLAUDE_CONFIG_DIR={} claude --verbose --add-dir ../other --continue",
                    w.user("work").display()
                ),
            ),
            (&b, "claude --continue".into()),
            (&d, format!("cd {user}/other && claude --ide --continue")),
        ] {
            let new = since_restart(&mut c, id).replace('\n', "");
            assert!(new.contains(&line), "{shell}: {line} is not in {new}");
        }
        // A key is not kept, and without it the agent would be another one.
        let new = since_restart(&mut c, &x);
        assert!(
            new.contains("Not kept: OPENAI_API_KEY. To go on: codex resume --last"),
            "{new}"
        );
        assert_eq!(pane(&mut c, &x)["agent"], Value::Null);
        for file in ["state.json", "state.journal"] {
            let text = std::fs::read(w.home.dir.join(file)).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&text).contains("sk-ant"), "{file}");
        }
    });
}

/// A copy of an agent in a shell runs in a pane of its own, with the variables that were in front of it.
#[test]
fn a_fork_of_an_agent_in_a_shell_has_the_same_account() {
    let mut w = World::new("cv-typed-fork");
    let mut c = w.client();
    let line = "CLAUDE_CONFIG_DIR=~/work claude --ide";
    let a = w.typed(&mut c, "proj", line, &["one"]);
    let b = w.typed(&mut c, "proj", "claude", &["two"]);
    let x = w.typed(
        &mut c,
        "proj",
        "OPENAI_API_KEY=sk-ant-0123456789abcdef0123456789 codex",
        &["three"],
    );
    let had = w.opened(3);
    let fork = |c: &mut Client, of: &str| {
        let r = c.call("pane.fork", json!({ "target": of }));
        r["pane"]["id"].as_str().unwrap().to_string()
    };
    let f = fork(&mut c, &a);
    let now = w.opened(5);
    assert!(now[&f] != had[&a] && now[&b] == had[&b], "{now:?}");
    let copy = (f.clone(), "copy".to_string(), had[&a].clone());
    assert!(w.diary().contains(&copy), "{:?}", w.diary());
    let env = format!("env CLAUDE_CONFIG_DIR={} claude", w.user("work").display());
    let own = format!("{env} --ide --continue --fork-session");
    assert_eq!(command(&mut c, &f), own);
    // A key is not kept, so the user has to type that one.
    let g = fork(&mut c, &x);
    c.wait_text(
        &g,
        "Not kept: OPENAI_API_KEY. To go on: codex fork --last",
        20,
    );
    let p = pane(&mut c, &g);
    assert!(p["agent"].is_null() && w.diary().len() == 5, "{p}");
    // The copy finds its own again.
    says(&mut c, &f, &["four"]);
    c.call("pane.close", json!({ "target": a }));
    drop(c);
    let mut c = w.restart();
    let again = w.opened(2);
    assert!(again[&f] == now[&f] && again[&b] == had[&b], "{again:?}");
    assert_eq!(command(&mut c, &f), format!("{env} --ide --continue"));
}

/// `claude -p`, another program, and an agent that was put aside with ctrl+z are not started by themselves.
#[test]
fn only_an_agent_that_somebody_talks_to_is_typed_again() {
    let mut w = World::new("cv-typed-none");
    let mut c = w.client();
    let a = w.typed(&mut c, "proj", "claude -p 'What is new?'", &[]);
    let b = w.shell(&mut c, "proj");
    say(&mut c, &b, "sleep 1000 || claude");
    until(&mut c, &b, "at work", |p| p["status"]["state"] == "working");
    let d = w.typed(&mut c, "proj", "claude", &["one"]);
    c.call("pane.input", json!({ "target": d, "data": "\u{1a}" }));
    until(&mut c, &d, "aside", |p| p["agent"].is_null());
    drop(c);
    let mut c = w.restart();
    w.stays_quiet();
    for id in [&a, &b, &d] {
        let p = pane(&mut c, id);
        assert_eq!(p["agent"], Value::Null, "{p}");
        assert!(!since_restart(&mut c, id).contains("claude"));
    }
}

/// Nothing was said before the restart: the agent finds nothing, and is typed once more without that.
#[test]
fn where_nothing_was_said_a_new_conversation_is_typed() {
    in_all_shells(|shell| {
        let mut w = World::with("cv-typed-empty", shell);
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude --verbose", &[]);
        w.opened(1);
        drop(c);
        let mut c = w.restart();
        assert_eq!(w.opened(1).len(), 1);
        let new = since_restart(&mut c, &a);
        assert!(new.contains("claude --verbose --continue"), "{new}");
        assert!(new.contains("No conversation found to continue"), "{new}");
        until(&mut c, &a, "claude", |p| p["agent"] == "claude");
        says(&mut c, &a, &["hello"]);
        // It is an agent like any other now.
        let before = w.opened(1);
        drop(c);
        let mut c = w.restart();
        assert_eq!(w.opened(1), before);
        until(&mut c, &a, "claude", |p| p["agent"] == "claude");
    });
}

/// A function of that name does something else first, so the agent is not there yet when somebody looks, and has ended
/// before the next look.
#[test]
fn an_agent_that_nobody_has_seen_is_typed_anew_too() {
    in_all_shells(|shell| {
        let mut w = World::with("cv-typed-late", shell);
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude --verbose", &[]);
        w.opened(1);
        w.shells_read("claude() { sleep 0.25; command claude \"$@\"; }");
        drop(c);
        let mut c = w.restart();
        assert_eq!(w.opened(1).len(), 1);
        let new = since_restart(&mut c, &a);
        assert!(new.contains("No conversation found to continue"), "{new}");
        until(&mut c, &a, "claude", |p| p["agent"] == "claude");
    });
}

/// Nobody can tell when a shell without its integration is ready, so the pane only says what to type.
#[test]
fn without_shell_integration_the_line_is_only_shown() {
    let mut w = World::new("cv-typed-hint");
    let off = "ladybird.set { shell_integration = false }\n";
    std::fs::write(w.home.dir.join("init.lua"), off).unwrap();
    w.srv.take().unwrap().stop();
    let mut c = w.start_anew();
    let a = w.typed(&mut c, "proj", "claude", &["it's one"]);
    let b = w.typed(&mut c, "proj", "claude", &["two"]);
    drop(c);
    let mut c = w.restart();
    w.stays_quiet();
    for (id, line) in [(&a, "'it'\\''s one'"), (&b, "two")] {
        let new = since_restart(&mut c, id);
        let line = format!("To go on: claude --resume {line})");
        assert!(new.contains(&line), "{line} is not in {new}");
        assert_eq!(pane(&mut c, id)["agent"], Value::Null);
    }
}

/// Who types something else before the shell is ready wants something else, and nothing is typed into that.
#[test]
fn a_command_of_the_user_comes_first() {
    in_all_shells(|shell| {
        if shell.ends_with("fish") {
            return;
        }
        let mut w = World::with("cv-typed-first", shell);
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude", &["one"]);
        let b = w.typed(&mut c, "other", "claude", &["two"]);
        w.shells_read("echo reading; sleep 1");
        // The prompt has begun, but it takes a while until somebody reads what is typed.
        w.shells_read("[ -z \"$ZSH_VERSION\" ] || setopt prompt_subst; PS1='$(sleep 0.5)$ '");
        drop(c);
        let mut c = w.restart();
        c.wait_text(&a, "reading", 20);
        say(&mut c, &a, "cat; echo over-$?");
        // The other one is not in the way of anybody.
        assert_eq!(w.opened(1).keys().next(), Some(&b), "{shell}");
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(w.diary().len(), 1, "{shell}: {:?}", w.diary());
        let new = since_restart(&mut c, &a);
        assert!(!new.contains("claude"), "{shell}: {new}");
        c.call("pane.input", json!({ "target": a, "data": "\u{4}" }));
        // Not at a later prompt either, nor after the next restart.
        c.wait_text(&a, "over-0", 20);
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(w.diary().len(), 1, "{shell}: {:?}", w.diary());
        drop(c);
        let c = w.restart();
        assert_eq!(w.opened(1).keys().next(), Some(&b), "{shell}");
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(w.diary().len(), 1, "{shell}: {:?}", w.diary());
        drop(c);
    });
}

/// When the computer shuts down, everything gets its signal at nearly the same time, the agents first.
#[test]
fn agents_that_a_shutdown_ends_come_back() {
    let mut w = World::new("cv-typed-off");
    let mut c = w.client();
    let a = w.typed(&mut c, "proj", "claude", &["one"]);
    let b = w.typed(&mut c, "other", "claude", &["two"]);
    let before = w.opened(2);
    for id in [&a, &b] {
        w.ends(&mut c, id);
    }
    drop(c);
    drop(w.srv.take());
    let mut c = w.start_anew();
    assert_eq!(w.opened(2), before);
    // Without a shutdown whoever ends an agent has ended it.
    until(&mut c, &a, "claude", |p| p["agent"] == "claude");
    w.ends(&mut c, &a);
    drop(c);
    let c = w.restart();
    assert_eq!(w.opened(1).keys().next(), Some(&b));
    drop(c);
}

/// A pane that was closed and brought back has the agent that went on in it meanwhile.
#[test]
fn an_agent_in_a_shell_outlives_undo() {
    let mut w = World::new("cv-typed-undo");
    let mut c = w.client();
    let a = w.typed(&mut c, "proj", "claude", &["one"]);
    let b = w.typed(&mut c, "proj", "claude", &["two"]);
    let before = w.opened(2);
    c.call("pane.close", json!({ "target": a, "undo_s": 60 }));
    c.call("close.undo", json!({}));
    assert_eq!(pane(&mut c, &a)["agent"], "claude");
    drop(c);
    let mut c = w.restart();
    assert_eq!(w.opened(2), before);
    for (id, title) in [(&a, "one"), (&b, "two")] {
        let line = format!("claude --resume {title}");
        assert!(since_restart(&mut c, id).contains(&line));
    }
}

/// Startup files that switch the integration off: nobody knows when that shell is ready.
#[test]
fn a_shell_that_does_not_say_when_it_is_ready_gets_the_line_shown() {
    // bash reads them before it gets the integration.
    let Some(zsh) = shells().into_iter().find(|s| s.ends_with("zsh")) else {
        return;
    };
    let mut w = World::with("cv-typed-mute", zsh);
    let mut c = w.client();
    let a = w.typed(&mut c, "proj", "claude", &["one"]);
    w.shells_read("precmd_functions=(); echo mute");
    drop(c);
    let mut c = w.restart();
    c.wait_text(&a, "mute", 20);
    c.wait_text(&a, "(To go on: claude --continue)", 60);
    assert!(w.diary().is_empty(), "{:?}", w.diary());
}

/// Another server program takes over while the agents run (docs/sessions.md, "Updating while programs run"). For
/// them that is no restart.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod next_server {
    use super::*;

    fn change(c: &mut Client) {
        let v = c.call("server.restart", json!({}));
        assert_eq!(v["version"], lb_proto::VERSION, "{v}");
    }

    /// Nobody is started, asked or given another conversation, and who asks goes on asking.
    #[test]
    fn it_changes_no_conversation() {
        let mut w = World::new("cv-next");
        let mut c = w.client();
        let a = w.agent(&mut c, "proj", &["claude"], &["one"]);
        let b = w.agent(&mut c, "proj", &["claude"], &["two"]);
        let x = w.agent(&mut c, "proj", &["codex"], &["three"]);
        let y = w.agent(&mut c, "proj", &["codex"], &["four"]);
        let s = w.typed(&mut c, "other", "claude --verbose", &["five"]);
        let before = w.opened(5);
        drop(c);
        let mut c = w.restart();
        w.opened(5);
        // These two show a list, and nobody has chosen yet.
        for id in [&x, &y] {
            asks(&mut c, id);
        }
        until(&mut c, &s, "claude", |p| p["agent"] == "claude");
        let all = [&a, &b, &x, &y, &s];
        let known = |c: &mut Client| {
            all.map(|id| {
                let p = pane(c, id);
                json!([p["pid"], p["command"], p["agent"], p["resume"]])
            })
        };
        let (had, diary) = (known(&mut c), w.diary());
        for _ in 0..3 {
            change(&mut c);
        }
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(w.diary(), diary);
        assert_eq!(known(&mut c), had);
        for id in [&x, &y] {
            asks(&mut c, id);
            say(&mut c, id, &before[id]);
            until(&mut c, id, "content", |p| p["status"]["state"] != "waiting");
        }
        // Closed with one server, and brought back with the next.
        c.call("pane.close", json!({ "target": s, "undo_s": 60 }));
        change(&mut c);
        c.call("close.undo", json!({}));
        assert_eq!(pane(&mut c, &s)["agent"], "claude");
        // A restart that is one finds everybody where they were.
        drop(c);
        let c = w.restart();
        let now = w.opened(5);
        for id in [&a, &b, &s] {
            assert_eq!(now[id], before[id]);
        }
        drop(c);
    }

    /// A shell that is not ready yet gets its agent from the next server, and only once.
    #[test]
    fn an_agent_is_typed_once() {
        in_all_shells(|shell| {
            let mut w = World::with("cv-next-typed", shell);
            let mut c = w.client();
            let a = w.typed(&mut c, "proj", "claude", &["one"]);
            let b = w.typed(&mut c, "proj", "claude", &["two"]);
            let before = w.opened(2);
            // It takes a while until there is a prompt, and then until somebody reads what is typed there.
            w.shells_read("sleep 0.5");
            w.shells_read("[ -z \"$ZSH_VERSION\" ] || setopt prompt_subst; PS1='$(sleep 0.5)$ '");
            drop(c);
            let mut c = w.restart();
            let t = Instant::now();
            // Each time a little later, so in every part of the start. A prompt of bash has to stand still for a fifth
            // of a second before something is typed there, and every server begins to count anew.
            let mut pause = Duration::ZERO;
            while w.diary().len() < 2 {
                change(&mut c);
                std::thread::sleep(pause);
                pause += Duration::from_millis(60);
                let so_far = w.diary();
                assert!(t.elapsed() < Duration::from_secs(30), "{shell}: {so_far:?}");
            }
            change(&mut c);
            assert_eq!(w.opened(2), before, "{shell}");
            for id in [&a, &b] {
                until(&mut c, id, "claude", |p| p["agent"] == "claude");
                // Typed again it would be a message.
                let new = since_restart(&mut c, id);
                assert!(!new.contains("heard"), "{shell}: {new}");
            }
        });
    }

    /// An agent that was told to go on ends because there is nothing, and only the next server sees it.
    #[test]
    fn who_finds_nothing_starts_anew() {
        let mut w = World::new("cv-next-empty");
        let mut c = w.client();
        let a = w.agent(&mut c, "proj", &["claude", "--verbose"], &[]);
        let b = w.typed(&mut c, "other", "claude --verbose", &[]);
        w.opened(2);
        // From now on it looks for a conversation only when it may.
        let agent = include_str!("fixtures/agent.sh");
        let waits = "\nuntil [ -e \"$HOME/may\" ]; do sleep 0.05; done\nhow=new";
        let slow = agent.replacen("\nhow=new", waits, 1);
        assert_ne!(slow, agent);
        w.its.agent("claude", &slow).unwrap();
        // Typed, it starts only after the first look at who is there.
        w.shells_read("claude() { sleep 0.1; command claude \"$@\"; }");
        drop(c);
        let mut c = w.restart();
        for id in [&a, &b] {
            c.wait_text(id, "[--continue]", 20);
        }
        change(&mut c);
        assert!(w.diary().is_empty(), "{:?}", w.diary());
        std::fs::write(w.user("may"), "").unwrap();
        w.opened(2);
        for id in [&a, &b] {
            c.wait_text(id, "No conversation found to continue", 10);
            until(&mut c, id, "claude", |p| p["agent"] == "claude");
            says(&mut c, id, &["hello"]);
        }
    }

    /// The agents get their signal, another server takes over, and then the computer shuts down.
    #[test]
    fn agents_that_a_shutdown_ends_come_back() {
        let mut w = World::new("cv-next-off");
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude", &["one"]);
        let b = w.typed(&mut c, "other", "claude", &["two"]);
        let before = w.opened(2);
        for id in [&a, &b] {
            w.ends(&mut c, id);
        }
        change(&mut c);
        drop(c);
        drop(w.srv.take());
        let c = w.start_anew();
        assert_eq!(w.opened(2), before);
        drop(c);
    }

    /// The shell never says that it is ready, and the server that was to say so to the user is gone.
    #[test]
    fn the_line_is_shown_in_the_end() {
        let Some(zsh) = shells().into_iter().find(|s| s.ends_with("zsh")) else {
            return;
        };
        let mut w = World::with("cv-next-mute", zsh);
        let mut c = w.client();
        let a = w.typed(&mut c, "proj", "claude", &["one"]);
        w.shells_read("precmd_functions=(); echo mute");
        drop(c);
        let mut c = w.restart();
        c.wait_text(&a, "mute", 20);
        change(&mut c);
        c.wait_text(&a, "(To go on: claude --continue)", 60);
        assert!(w.diary().is_empty(), "{:?}", w.diary());
    }
}
