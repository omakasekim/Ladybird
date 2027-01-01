//! Integration tests for `lb agent`, `lb tree`, `lb branch`, and `lb session export|import`.
//!
//! Uses only fake agent shell scripts via `common::FAKE_AGENT`; never invokes real agents.

mod common;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use common::{Server, path_str};
use lb_common::standins::{self, StandIns};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child already taken")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn str_vec(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("expected JSON array, got {v}"))
        .iter()
        .map(|x| {
            x.as_str()
                .unwrap_or_else(|| panic!("expected string element in {v}"))
                .to_string()
        })
        .collect()
}

fn wait_for_capture(srv: &Server, target: &str, needle: &str) -> String {
    srv.until(
        10,
        &format!("capture of {target} to contain {needle:?}"),
        || {
            let text = srv.capture(target);
            text.contains(needle).then_some(text)
        },
    )
}

fn wait_for_state(srv: &Server, id: &str, want: &str) {
    srv.until(10, &format!("pane {id} state == {want}"), || {
        let pane = srv.pane(id);
        let state = pane["status"]["state"].as_str()?;
        (state == want).then_some(())
    });
}

/// `lb agent watch` with these arguments, once it listens, and the file with what it says. Events from
/// before are lost, and macOS takes half a second or more for the first start of a new `lb`. So a
/// pane of its own changes its status until the watcher has said so.
fn watcher(srv: &Server, args: &[&str]) -> (ChildGuard, PathBuf) {
    let said = srv.home.join("watch.out");
    let watch = ChildGuard::new(
        srv.lb_cmd()
            .args(["agent", "watch"])
            .args(args)
            .stdout(std::fs::File::create(&said).unwrap())
            .spawn()
            .unwrap(),
    );
    let other = srv.script("gemini", "#!/bin/bash\nexec sleep 600\n");
    let pane = srv.call(
        "run",
        json!({ "command": [path_str(&other)], "label": "other" }),
    );
    let id = pane["pane"]["id"].as_str().unwrap();
    let mut states = ["working", "idle"].iter().cycle();
    srv.until(30, "the watcher to listen", || {
        let state = states.next().unwrap();
        srv.call("status.set", json!({ "target": id, "state": state }));
        let text = std::fs::read_to_string(&said).unwrap();
        text.contains(" other ").then_some(())
    });
    srv.call("pane.close", json!({ "target": id }));
    (watch, said)
}

fn list_items<'a>(v: &'a Value, keys: &[&str]) -> &'a [Value] {
    if let Some(a) = v.as_array() {
        return a;
    }
    for k in keys {
        if let Some(a) = v.get(*k).and_then(Value::as_array) {
            return a;
        }
    }
    panic!("expected array or one of {keys:?} in {v}")
}

fn entry_matches(entry: &Value, id: &str, label: &str) -> bool {
    let matches_field = |k: &str| {
        matches!(
            entry.get(k).and_then(Value::as_str),
            Some(s) if s == id || s == label
        )
    };
    matches_field("pane") || matches_field("id") || matches_field("label")
}

fn entry_state(entry: &Value) -> Option<&str> {
    entry
        .pointer("/status/state")
        .or_else(|| entry.get("status"))
        .or_else(|| entry.get("state"))
        .and_then(Value::as_str)
}

fn find_tree_node<'a>(nodes: &'a [Value], id: &str) -> Option<&'a Value> {
    for n in nodes {
        if n["pane"].as_str() == Some(id) {
            return Some(n);
        }
        if let Some(children) = n["children"].as_array()
            && let Some(found) = find_tree_node(children, id)
        {
            return Some(found);
        }
    }
    None
}

fn tree_roots(tree: &Value) -> &[Value] {
    let sessions = tree["sessions"]
        .as_array()
        .unwrap_or_else(|| panic!("expected sessions array in tree: {tree}"));
    sessions
        .first()
        .unwrap_or_else(|| panic!("expected at least one session in tree: {tree}"))["roots"]
        .as_array()
        .unwrap_or_else(|| panic!("expected roots array in tree: {tree}"))
}

#[test]
fn spawn_claude_prompt_and_prompt_file() {
    let srv = Server::start("spcl");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let b = path_str(&claude);

    let res = srv.json(&[
        "agent",
        "spawn",
        "claude",
        "--bin",
        b,
        "--label",
        "a1",
        "--prompt",
        "fix the bug",
    ]);
    let id1 = res["pane"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("spawn missing pane.id: {res}"));
    let p1 = srv.pane(id1);
    assert_eq!(p1["agent"], "claude", "pane meta: {p1}");
    assert_eq!(str_vec(&p1["resume"]), vec![b, "--continue"]);
    assert_eq!(str_vec(&p1["command"]), vec![b, "fix the bug"]);
    wait_for_capture(&srv, id1, "fake-agent argv: [fix the bug]");

    let prompt_path = srv.home.join("prompt.txt");
    std::fs::write(&prompt_path, "from prompt file").unwrap();
    let res2 = srv.json(&[
        "agent",
        "spawn",
        "claude",
        "--bin",
        b,
        "--label",
        "a2",
        "--prompt-file",
        path_str(&prompt_path),
    ]);
    let id2 = res2["pane"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("spawn missing pane.id: {res2}"));
    let p2 = srv.pane(id2);
    assert_eq!(p2["agent"], "claude", "pane meta: {p2}");
    assert_eq!(str_vec(&p2["resume"]), vec![b, "--continue"]);
    assert_eq!(str_vec(&p2["command"]), vec![b, "from prompt file"]);
    wait_for_capture(&srv, id2, "fake-agent argv: [from prompt file]");

    let res3 = srv.json(&[
        "agent",
        "spawn",
        "claude",
        "--bin",
        b,
        "--label",
        "a3",
        "--prompt",
        "do it",
        "--",
        "--model",
        "opus",
        "--verbose",
    ]);
    let id3 = res3["pane"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("spawn missing pane.id: {res3}"));
    let p3 = srv.pane(id3);
    assert_eq!(
        str_vec(&p3["command"]),
        vec![b, "--model", "opus", "--verbose", "do it"]
    );
    assert_eq!(
        str_vec(&p3["resume"]),
        vec![b, "--model", "opus", "--verbose", "--continue"]
    );
    wait_for_capture(
        &srv,
        id3,
        "fake-agent argv: [--model] [opus] [--verbose] [do it]",
    );
}

#[test]
fn spawn_gemini_and_codex_rules() {
    let srv = Server::start("spgc");
    let gemini = srv.script("gemini", common::FAKE_AGENT);
    let codex = srv.script("codex", common::FAKE_AGENT);
    let gb = path_str(&gemini);
    let cb = path_str(&codex);

    let gres = srv.json(&[
        "agent",
        "spawn",
        "gemini",
        "--bin",
        gb,
        "--label",
        "g1",
        "--prompt",
        "hello gemini",
    ]);
    let gid = gres["pane"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("spawn missing pane.id: {gres}"));
    let gp = srv.pane(gid);
    assert_eq!(gp["agent"], "gemini", "pane meta: {gp}");
    assert_eq!(str_vec(&gp["command"]), vec![gb, "-i", "hello gemini"]);
    assert_eq!(str_vec(&gp["resume"]), vec![gb, "--resume", "latest"]);
    wait_for_capture(&srv, gid, "fake-agent argv: [-i] [hello gemini]");

    let cres = srv.json(&[
        "agent",
        "spawn",
        "codex",
        "--bin",
        cb,
        "--label",
        "c1",
        "--prompt",
        "hello codex",
        "--",
        "--full-auto",
    ]);
    let cid = cres["pane"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("spawn missing pane.id: {cres}"));
    let cp = srv.pane(cid);
    assert_eq!(cp["agent"], "codex", "pane meta: {cp}");
    assert_eq!(
        str_vec(&cp["resume"]),
        vec![cb, "--full-auto", "resume", "--last"]
    );
    let ccmd = str_vec(&cp["command"]);
    assert_eq!(ccmd[0], cb);
    assert_eq!(ccmd[1], "--full-auto");
    assert!(ccmd.contains(&"hello codex".to_string()), "cmd: {ccmd:?}");
    wait_for_capture(&srv, cid, "fake-agent argv: [--full-auto] [hello codex]");
}

/// `agents` in init.lua: started with a prompt alone, in a fleet and in a plan, and after a restart without it.
#[test]
fn agents_of_the_user_are_kinds_like_the_others() {
    let mut srv = Server::prepare("own");
    let bin = srv.script("opencode", common::FAKE_AGENT);
    let b = path_str(&bin);
    let init = format!(
        "ladybird.set {{ agents = {{ opencode = {{ command = {{ {b:?}, \"run\" }}, prompt = \"--prompt\", \
         resume = {{ \"--continue\" }} }}, broken = {{ prompt = 1 }} }} }}"
    );
    std::fs::write(srv.home.join("init.lua"), init).unwrap();
    srv.spawn();

    let res = srv.json(&[
        "agent", "spawn", "opencode", "-l", "o1", "--prompt", "-v fails",
    ]);
    let id = res["pane"]["id"].as_str().unwrap().to_string();
    let p = srv.pane(&id);
    assert_eq!(str_vec(&p["command"]), [b, "run", "--prompt=-v fails"]);
    assert_eq!(str_vec(&p["resume"]), [b, "run", "--continue"]);
    wait_for_capture(&srv, &id, "fake-agent argv: [run] [--prompt=-v fails]");
    wait_for_state(&srv, &id, "waiting");

    for (name, says) in [
        (
            "nobody",
            "there are claude, codex, gemini, agy, broken, opencode",
        ),
        ("broken", "setting agents.broken: prompt must be"),
        ("Not-a-name", "possible values: claude, codex, gemini, agy"),
    ] {
        let out = srv.lb(&["agent", "spawn", name]);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(says), "{name}: {err}");
    }

    let plan = srv.user.join("p.toml");
    let task = |agent: &str| {
        format!("name = \"p\"\n[[task]]\nid = \"t\"\nagent = {agent:?}\nprompt = \"go\"\n")
    };
    std::fs::write(&plan, task("nobody")).unwrap();
    let out = srv.lb(&["plan", "run", path_str(&plan)]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("task t") && err.contains("unknown agent nobody"),
        "before anything starts: {err}"
    );
    std::fs::write(&plan, task("opencode")).unwrap();
    assert!(
        srv.lb(&["plan", "run", "--detach", path_str(&plan)])
            .status
            .success()
    );
    srv.until(20, "the plan's agent", || {
        let all = srv.call("state.get", json!({}));
        let all = all["panes"].as_object()?.values();
        all.map(|p| str_vec(&p["command"]))
            .find(|c| *c == [b, "run", "--prompt", "go"])
    });
    assert!(srv.lb(&["plan", "cancel"]).status.success());

    srv.restart();
    wait_for_capture(&srv, &id, "fake-agent argv: [run] [--continue]");
}

/// ctrl+z and `fg` while a command waits for an agent: on Linux its read ends early then, which is not the server's end.
#[test]
fn a_wait_that_was_suspended_goes_on() {
    let srv = Server::start("susp");
    let res = srv.call(
        "run",
        json!({ "command": ["sleep", "600"], "agent": "claude" }),
    );
    let id = res["pane"]["id"].as_str().unwrap().to_string();
    let file = std::fs::read(srv.home.join("server.json")).unwrap();
    let file: serde_json::Value = serde_json::from_slice(&file).unwrap();
    let url = format!("ws://127.0.0.1:{}", file["port"]);
    let token = file["token"].as_str().unwrap();
    for way in [&[][..], &["--server", &url, "--token", token]] {
        let mut args = way.to_vec();
        args.extend(["agent", "wait", &id, "--state", "failed", "--timeout", "3"]);
        let t = std::time::Instant::now();
        let wait = srv
            .lb_cmd()
            .args(args)
            .stderr(std::process::Stdio::piped())
            .spawn();
        let mut wait = wait.unwrap();
        let pid = i32::try_from(wait.id()).unwrap();
        for signal in [libc::SIGSTOP, libc::SIGCONT] {
            std::thread::sleep(std::time::Duration::from_millis(700));
            assert!(wait.try_wait().unwrap().is_none(), "it waits");
            // SAFETY: a signal to a child that has not been waited for.
            assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
        }
        let out = wait.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("closed"), "{way:?}: {err}");
        assert_eq!(out.status.code(), Some(124), "{way:?}: {err}");
        let took = t.elapsed();
        assert!(took.as_secs_f64() < 4.5, "{way:?}: {took:?}");
    }
}

#[test]
fn agent_ls_filters_plain_panes() {
    let srv = Server::start("als");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let b = path_str(&claude);

    let plain = srv.call("run", json!({ "command": ["sleep", "100"] }));
    let plain_id = plain["pane"]["id"].as_str().unwrap();

    let spawned = srv.json(&[
        "agent", "spawn", "claude", "--bin", b, "--label", "a1", "--prompt", "hi",
    ]);
    let agent_id = spawned["pane"]["id"].as_str().unwrap();
    wait_for_state(&srv, agent_id, "waiting");

    let ls_json = srv.json(&["agent", "ls"]);
    let items = list_items(&ls_json, &["agents", "panes", "items"]);
    let a1 = items
        .iter()
        .find(|e| entry_matches(e, agent_id, "a1"))
        .unwrap_or_else(|| panic!("a1 missing from agent ls: {ls_json}"));
    assert_eq!(entry_state(a1), Some("waiting"), "agent entry: {a1}");
    assert!(
        !items.iter().any(|e| entry_matches(e, plain_id, plain_id)),
        "plain pane should be hidden without --all: {ls_json}"
    );

    let ls_all = srv.json(&["agent", "ls", "--all"]);
    let all_items = list_items(&ls_all, &["agents", "panes", "items"]);
    assert!(
        all_items
            .iter()
            .any(|e| entry_matches(e, plain_id, plain_id)),
        "plain pane should appear with --all: {ls_all}"
    );

    let human = srv.lb(&["agent", "ls"]);
    assert!(
        human.status.success(),
        "lb agent ls failed: {}",
        String::from_utf8_lossy(&human.stderr)
    );
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("a1"), "human output missing a1: {text:?}");
    assert!(
        text.contains("waiting"),
        "human output missing state: {text:?}"
    );
    assert!(
        !text.contains(plain_id),
        "human output should hide plain pane {plain_id}: {text:?}"
    );
}

/// Whoever answers from here sees all of the command, or is told that they do not.
#[test]
fn pending_shows_a_long_command_in_full() {
    let srv = Server::start("long");
    let menu =
        "printf 'Do you want to proceed?\\n\\xe2\\x9d\\xaf 1. Yes\\n  2. No\\n'\nsleep 600\n";
    let ask = |label: &str, steps: usize| {
        let body = format!(
            "#!/bin/bash\nprintf 'Bash command\\nrm -rf everything\\n'\nfor i in $(seq {steps}); do echo \"step $i;\"; done\n{menu}"
        );
        let bin = srv.script(label, &body);
        let v = srv.json(&[
            "agent",
            "spawn",
            "codex",
            "--bin",
            path_str(&bin),
            "--label",
            label,
        ]);
        wait_for_state(&srv, v["pane"]["id"].as_str().unwrap(), "waiting");
    };
    ask("fits", 14);
    ask("scrolled", 60);
    let v = srv.json(&["agent", "pending"]);
    let of = |label: &str| {
        let l = v["pending"].as_array().unwrap();
        l.iter().find(|p| p["label"] == label).unwrap().clone()
    };
    let fits = of("fits");
    assert!(
        fits["prompt"]
            .as_str()
            .unwrap()
            .contains("rm -rf everything"),
        "{fits}"
    );
    assert_eq!(fits["missing"], Value::Null, "{fits}");
    let scrolled = of("scrolled");
    assert!(
        scrolled["missing"]
            .as_str()
            .unwrap_or("")
            .contains("above the screen"),
        "{scrolled}"
    );
    let human = srv.lb(&["agent", "pending"]);
    let text = String::from_utf8_lossy(&human.stdout).to_string();
    assert_eq!(text.matches("Not all of it is here").count(), 1, "{text}");
}

#[test]
fn approval_routing_pending_answer_and_wait() {
    let srv = Server::start("aprv");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let b = path_str(&claude);

    let spawned = srv.json(&[
        "agent", "spawn", "claude", "--bin", b, "--label", "a1", "--prompt", "edit",
    ]);
    let id = spawned["pane"]["id"].as_str().unwrap();

    let wait_ok = srv.lb(&[
        "agent",
        "wait",
        "a1",
        "--state",
        "waiting",
        "--timeout",
        "10",
    ]);
    assert!(
        wait_ok.status.success(),
        "wait waiting failed: {}{}",
        String::from_utf8_lossy(&wait_ok.stdout),
        String::from_utf8_lossy(&wait_ok.stderr)
    );

    let pending = srv.json(&["agent", "pending"]);
    let pitems = list_items(&pending, &["pending", "agents", "panes", "items"]);
    let entry = pitems
        .iter()
        .find(|e| entry_matches(e, id, "a1"))
        .unwrap_or_else(|| panic!("a1 missing from agent pending: {pending}"));
    let entry_text = entry.to_string();
    assert!(
        entry_text.contains("Do you want to make this edit"),
        "pending entry missing prompt line: {entry}"
    );
    assert!(
        entry_text.contains("1. Yes"),
        "pending entry missing option line: {entry}"
    );

    let ans = srv.lb(&["agent", "answer", "a1", "1"]);
    assert!(
        ans.status.success(),
        "answer failed: {}{}",
        String::from_utf8_lossy(&ans.stdout),
        String::from_utf8_lossy(&ans.stderr)
    );
    wait_for_capture(&srv, id, "answered: 1");
    wait_for_state(&srv, id, "done");

    let refused = srv.lb(&["agent", "answer", "a1", "x"]);
    assert!(
        !refused.status.success(),
        "answer without --force on done agent should fail"
    );

    let forced = srv.lb(&["agent", "answer", "a1", "x", "--force"]);
    assert!(
        forced.status.success(),
        "answer with --force should succeed: {}{}",
        String::from_utf8_lossy(&forced.stdout),
        String::from_utf8_lossy(&forced.stderr)
    );

    let wait_to = srv.lb(&["agent", "wait", "a1", "--state", "failed", "--timeout", "1"]);
    assert_eq!(
        wait_to.status.code(),
        Some(124),
        "expected exit 124 on wait timeout, got {:?}: {}{}",
        wait_to.status.code(),
        String::from_utf8_lossy(&wait_to.stdout),
        String::from_utf8_lossy(&wait_to.stderr)
    );
}

#[test]
fn watch_on_waiting_exits_after_count() {
    let srv = Server::start("wtch");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let hook_file = srv.home.join("watch.log");
    let hook_cmd = format!(
        "echo \"$LB_PANE $LB_STATE $LB_LABEL\" >> {}",
        path_str(&hook_file)
    );
    let spawned = srv.json(&[
        "agent",
        "spawn",
        "claude",
        "--bin",
        path_str(&claude),
        "--label",
        "a1",
        "--prompt",
        "watch me",
    ]);
    let id = spawned["pane"]["id"].as_str().unwrap();
    wait_for_state(&srv, id, "waiting");

    let said = srv.home.join("watch.out");
    let mut watch = ChildGuard::new(
        srv.lb_cmd()
            .args(["agent", "watch", "--count", "2", "--on-waiting", &hook_cmd])
            .stdout(std::fs::File::create(&said).unwrap())
            .spawn()
            .unwrap(),
    );
    // Nobody knows from when on it listens. Of two changes in a row, one is to `waiting`.
    let mut states = ["working", "waiting"].iter().cycle();
    let status = srv.until(30, "the watcher to end", || {
        let state = states.next().unwrap();
        srv.call("status.set", json!({ "target": id, "state": state }));
        watch.as_mut().try_wait().unwrap()
    });
    assert!(status.success(), "lb agent watch exited with {status}");
    let text = std::fs::read_to_string(&said).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");

    let expected = format!("{id} waiting a1");
    srv.until(10, "on-waiting hook output", || {
        let s = std::fs::read_to_string(&hook_file).ok()?;
        s.contains(&expected).then_some(())
    });
}

#[test]
fn watch_on_failed_hook() {
    let srv = Server::start("wfai");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let fail_script = format!(
        "#!/bin/bash\nexport FAKE_FAIL=1\nexec {} \"$@\"\n",
        path_str(&claude)
    );
    let failing = srv.script("claude-fail", &fail_script);
    let fb = path_str(&failing);

    let hook_file = srv.home.join("failed.log");
    let hook_cmd = format!(
        "echo \"$LB_PANE $LB_STATE $LB_LABEL\" >> {}",
        path_str(&hook_file)
    );

    let (_watch, said) = watcher(&srv, &["--on-failed", &hook_cmd]);

    let spawned = srv.json(&[
        "agent",
        "spawn",
        "claude",
        "--bin",
        fb,
        "--label",
        "f1",
        "--prompt",
        "fail please",
    ]);
    let id = spawned["pane"]["id"].as_str().unwrap();

    wait_for_state(&srv, id, "waiting");
    let ans = srv.lb(&["agent", "answer", "f1", "1"]);
    assert!(
        ans.status.success(),
        "answer failed: {}{}",
        String::from_utf8_lossy(&ans.stdout),
        String::from_utf8_lossy(&ans.stderr)
    );

    let expected = format!("{id} failed f1");
    let t = Instant::now();
    while !std::fs::read_to_string(&hook_file).is_ok_and(|s| s.contains(&expected)) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "no {expected:?} from the hook; the watcher said:\n{}",
            std::fs::read_to_string(&said).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// An agent that is started by hand in a shell the watcher has known for longer, and a label that
/// comes later still.
#[test]
fn watch_follows_a_shell_that_becomes_an_agent() {
    let srv = Server::start("wshell");
    // Says nothing about itself, as most agents: its output has to do.
    let script = srv.script(
        "agent.sh",
        "#!/bin/bash\nfor i in {1..25}; do echo \"step $i\"; sleep 0.1; done\n\
         printf 'Do you want to proceed?\\n\\xe2\\x9d\\xaf 1. Yes\\n  2. No\\n'\nread -r -n 1\n",
    );
    let shell = srv.call("run", json!({ "command": ["/bin/sh"] }));
    let id = shell["pane"]["id"].as_str().unwrap();
    srv.until(20, "an idle shell", || {
        (srv.pane(id)["status"]["state"] == "idle").then_some(())
    });
    let hook_file = srv.home.join("seen.log");
    let hook = format!(
        "echo \"$LB_PANE $LB_STATE $LB_AGENT $LB_LABEL\" >> {}",
        path_str(&hook_file)
    );
    let (_watch, _) = watcher(&srv, &["--on-change", &hook]);
    let seen = |what: &str| {
        srv.until(10, what, || {
            std::fs::read_to_string(&hook_file)
                .ok()?
                .contains(what)
                .then_some(())
        });
    };
    // A process by the name of the agent, as its own program would be.
    let line = format!(
        "/bin/bash -c 'exec -a claude /bin/bash {}'\n",
        path_str(&script)
    );
    srv.call("pane.input", json!({ "target": id, "data": line }));
    seen(&format!("{id} working claude"));
    srv.call("pane.label", json!({ "target": id, "label": "late" }));
    seen(&format!("{id} waiting claude late"));
}

/// One that only answers, typed as the user does it: its start and its end are told, and nothing of the commands
/// before and after it.
#[test]
fn watch_tells_all_of_an_agent_in_a_shell() {
    let mut srv = Server::prepare("wtyped");
    let its = StandIns::new(&srv.user).unwrap();
    srv.spawn_with(&[("PATH", standins::PATH)]);
    let r = srv.call("session.create", json!({}));
    let id = r["pane"]["id"].as_str().unwrap();
    let types = |line: &str| {
        let data = format!("{line}\r");
        srv.call("pane.input", json!({ "target": id, "data": data }));
    };
    let shows = |what: &str| {
        srv.until(20, what, || {
            let r = srv.call("pane.capture", json!({ "target": id }));
            r["text"].as_str().unwrap().contains(what).then_some(())
        });
    };
    types("command -v claude");
    shows(its.path("claude").to_str().unwrap());
    let (_watch, said) = watcher(&srv, &[]);
    types("sleep 0.2; echo $((6 * 7))");
    shows("42");
    types("claude -p 'What is new?'");
    shows("the answer of claude");
    // Here it is gone before the line is at its end.
    types("claude -p 'And now?'; echo $((8 * 9)); sleep 0.2");
    shows("72");
    types("sleep 0.2; echo $((7 * 8))");
    shows("56");
    srv.until(20, "the prompt", || {
        (srv.pane(id)["attention"]["need"] == "prompt").then_some(())
    });
    // One more change of another pane, and whatever is not there by then does not come any more.
    let gemini = srv.script("gemini", "#!/bin/bash\nexec sleep 600\n");
    let last = srv.call(
        "run",
        json!({ "command": [path_str(&gemini)], "label": "last" }),
    );
    let last = json!({ "target": last["pane"]["id"], "state": "waiting" });
    srv.call("status.set", last);
    let told = srv.until(20, "the last change", || {
        let text = std::fs::read_to_string(&said).unwrap();
        text.contains(" last ").then_some(text)
    });
    let of_shell = told
        .lines()
        .filter_map(|l| l.split_once(&format!(" {id} ")));
    let of_shell: Vec<&str> = of_shell.map(|(_, what)| what).collect();
    assert_eq!(
        of_shell,
        [
            "claude done -> working",
            "claude working -> done",
            "claude done -> working",
            "claude working -> done"
        ],
        "{told}"
    );
}

#[test]
fn lineage_from_inside_pane_and_no_lineage() {
    let srv = Server::start("lin");
    let claude = srv.script("claude", common::FAKE_AGENT);
    let b = path_str(&claude);

    let parent = srv.call(
        "run",
        json!({ "command": ["sleep", "100"], "label": "parent" }),
    );
    let parent_id = parent["pane"]["id"].as_str().unwrap();

    let out = srv.lb_env(
        &[
            "--json", "agent", "spawn", "claude", "--bin", b, "--label", "child",
        ],
        &[("LADYBIRD_PANE", parent_id)],
    );
    assert!(
        out.status.success(),
        "spawn with LADYBIRD_PANE failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let child_res: Value = serde_json::from_slice(&out.stdout).unwrap();
    let child_id = child_res["pane"]["id"].as_str().unwrap();
    let child_pane = srv.pane(child_id);
    assert_eq!(
        child_pane["lineage"]["parent"].as_str(),
        Some(parent_id),
        "child lineage: {child_pane}"
    );

    let out_no = srv.lb_env(
        &[
            "--json",
            "agent",
            "spawn",
            "claude",
            "--bin",
            b,
            "--label",
            "orphan",
            "--no-lineage",
        ],
        &[("LADYBIRD_PANE", parent_id)],
    );
    assert!(
        out_no.status.success(),
        "spawn with --no-lineage failed: {}{}",
        String::from_utf8_lossy(&out_no.stdout),
        String::from_utf8_lossy(&out_no.stderr)
    );
    let orphan_res: Value = serde_json::from_slice(&out_no.stdout).unwrap();
    let orphan_id = orphan_res["pane"]["id"].as_str().unwrap();
    let orphan_pane = srv.pane(orphan_id);
    assert!(
        orphan_pane.get("lineage").is_none_or(Value::is_null),
        "expected no lineage with --no-lineage: {orphan_pane}"
    );
}

#[test]
fn tree_and_branch_nesting_and_detach() {
    let srv = Server::start("tree");
    let root = srv.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "root" }),
    );
    let root_id = root["pane"]["id"].as_str().unwrap();

    let br_a = srv.json(&["branch", "root", "--label", "try-a"]);
    let id_a = br_a["pane"]["id"].as_str().unwrap();
    assert_eq!(br_a["pane"]["label"], "try-a");
    assert_eq!(br_a["pane"]["lineage"]["parent"], root_id);
    assert_eq!(br_a["pane"]["lineage"]["label"], "try-a");

    let br_b = srv.json(&["branch", "try-a", "--label", "try-b"]);
    let id_b = br_b["pane"]["id"].as_str().unwrap();
    assert_eq!(br_b["pane"]["label"], "try-b");
    assert_eq!(br_b["pane"]["lineage"]["parent"], id_a);
    assert_eq!(br_b["pane"]["lineage"]["label"], "try-b");

    let tree_json = srv.json(&["tree"]);
    let roots = tree_roots(&tree_json);
    let root_node = find_tree_node(roots, root_id)
        .unwrap_or_else(|| panic!("root missing from tree: {tree_json}"));
    let node_a = root_node["children"]
        .as_array()
        .and_then(|c| c.iter().find(|n| n["pane"].as_str() == Some(id_a)))
        .unwrap_or_else(|| panic!("try-a not nested under root: {tree_json}"));
    let node_b = node_a["children"]
        .as_array()
        .and_then(|c| c.iter().find(|n| n["pane"].as_str() == Some(id_b)))
        .unwrap_or_else(|| panic!("try-b not nested under try-a: {tree_json}"));
    assert_eq!(node_b["branch"], "try-b");

    let human = srv.lb(&["tree"]);
    assert!(
        human.status.success(),
        "lb tree failed: {}",
        String::from_utf8_lossy(&human.stderr)
    );
    let htext = String::from_utf8_lossy(&human.stdout);
    assert!(
        htext.contains("try-a"),
        "human tree missing try-a: {htext:?}"
    );
    assert!(
        htext.contains("try-b"),
        "human tree missing try-b: {htext:?}"
    );
    assert!(
        htext.contains("└─"),
        "human tree missing box-drawing └─: {htext:?}"
    );

    let close = srv.lb(&["close", "try-a"]);
    assert!(
        close.status.success(),
        "lb close try-a failed: {}",
        String::from_utf8_lossy(&close.stderr)
    );

    let after_json = srv.json(&["tree"]);
    let after_roots = tree_roots(&after_json);
    let detached_b = after_roots
        .iter()
        .find(|n| n["pane"].as_str() == Some(id_b))
        .unwrap_or_else(|| panic!("try-b should be a root after closing try-a: {after_json}"));
    assert_eq!(
        detached_b["detached"], true,
        "try-b should be detached: {after_json}"
    );

    let after_human = srv.lb(&["tree"]);
    assert!(after_human.status.success());
    let atext = String::from_utf8_lossy(&after_human.stdout);
    assert!(
        atext.contains("↖"),
        "human tree after detach missing ↖: {atext:?}"
    );
}

#[test]
fn session_export_import_default_and_run() {
    let srv = Server::start("sexp");
    let p1 = srv.call(
        "run",
        json!({ "command": ["sh", "-c", "echo hello-export; sleep 300"], "label": "exp1" }),
    );
    let id1 = p1["pane"]["id"].as_str().unwrap();
    let p2 = srv.call(
        "run",
        json!({
            "command": ["sh", "-c", "echo hello-export; sleep 300"],
            "label": "exp2",
            "split": "right",
        }),
    );
    let id2 = p2["pane"]["id"].as_str().unwrap();

    wait_for_capture(&srv, id1, "hello-export");
    wait_for_capture(&srv, id2, "hello-export");

    let export_path = srv.home.join("test.lbsession");
    let exp = srv.lb(&["session", "export", "-o", path_str(&export_path)]);
    assert!(
        exp.status.success(),
        "session export failed: {}{}",
        String::from_utf8_lossy(&exp.stdout),
        String::from_utf8_lossy(&exp.stderr)
    );
    let bytes = std::fs::read(&export_path).unwrap();
    assert!(
        bytes.len() >= 4 && bytes[..4] == [0x28, 0xB5, 0x2F, 0xFD],
        "export does not start with zstd magic"
    );
    let mode = std::fs::metadata(&export_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "export file mode should be 0600, got {mode:o}");

    let imp = srv.json(&[
        "session",
        "import",
        path_str(&export_path),
        "--name",
        "copy",
    ]);
    assert_eq!(imp["session"]["name"], "copy", "import result: {imp}");
    let panes_map = imp["panes"]
        .as_object()
        .unwrap_or_else(|| panic!("import missing panes map: {imp}"));
    assert_eq!(panes_map.len(), 2, "expected 2 imported panes: {imp}");

    let mut labels = Vec::new();
    for new_id in panes_map.values().filter_map(Value::as_str) {
        let meta = srv.pane(new_id);
        labels.push(meta["label"].as_str().unwrap_or("").to_string());
        let cap = wait_for_capture(&srv, new_id, "imported; was running");
        assert!(
            cap.contains("hello-export"),
            "imported pane {new_id} missing scrollback: {cap:?}"
        );
    }
    labels.sort();
    assert_eq!(labels, vec!["exp1-2", "exp2-2"]);

    let imp_run = srv.json(&[
        "session",
        "import",
        path_str(&export_path),
        "--name",
        "copy-run",
        "--run",
    ]);
    let run_map = imp_run["panes"].as_object().unwrap();
    for new_id in run_map.values().filter_map(Value::as_str) {
        srv.until(10, &format!("pane {new_id} second hello-export"), || {
            let cap = srv.capture(new_id);
            let after = cap.split("imported").nth(1)?;
            after.contains("hello-export").then_some(())
        });
    }

    let garbage = srv.home.join("garbage.lbsession");
    std::fs::write(&garbage, b"not a zstd or json file").unwrap();
    let bad1 = srv.lb(&["session", "import", path_str(&garbage)]);
    assert!(!bad1.status.success(), "garbage import should fail");

    let wrong_json = srv.home.join("wrong.json");
    std::fs::write(&wrong_json, r#"{"format":"other","version":1}"#).unwrap();
    let bad2 = srv.lb(&["session", "import", path_str(&wrong_json)]);
    assert!(!bad2.status.success(), "wrong format import should fail");
}

#[test]
fn session_import_sanitizes_scrollback() {
    let mut srv = Server::start("ssec");
    let p = srv.call(
        "run",
        json!({ "command": ["sleep", "300"], "label": "sec1" }),
    );
    let orig_id = p["pane"]["id"].as_str().unwrap();

    let mut doc = srv.call("session.export", json!({}));
    let evil = b"\x1b]7711;resume=touch PWNED\x07\x1b]52;c;aGk=\x07\x1b[6nSAFE-TEXT";
    doc["panes"][orig_id]["scrollback_b64"] = json!(B64.encode(evil));

    let evil_path = srv.home.join("evil.json");
    std::fs::write(&evil_path, serde_json::to_vec(&doc).unwrap()).unwrap();

    let imp = srv.json(&["session", "import", path_str(&evil_path), "--name", "sec"]);
    let new_id = imp["panes"][orig_id]
        .as_str()
        .unwrap_or_else(|| panic!("import missing remapped pane: {imp}"))
        .to_string();

    wait_for_capture(&srv, &new_id, "SAFE-TEXT");
    let meta = srv.pane(&new_id);
    assert!(
        meta.get("resume").is_none_or(Value::is_null),
        "imported pane must not inherit injected resume: {meta}"
    );

    srv.restart();
    let pwned = srv.user.join("PWNED");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(1) {
        assert!(!pwned.exists(), "injected resume command executed!");
        std::thread::sleep(Duration::from_millis(50));
    }
    let meta_after = srv.pane(&new_id);
    assert!(
        meta_after.get("resume").is_none_or(Value::is_null),
        "resume should stay null after restart: {meta_after}"
    );
}

#[test]
fn lb_wait_until_prompt_fresh_and_attention() {
    let srv = Server::start("attn-cli");
    let r = srv.call("session.create", json!({}));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    srv.until(15, "first prompt", || {
        (srv.pane(&id)["attention"]["need"] == "prompt").then_some(())
    });
    let out = srv.lb(&["send", &id, "sleep 0.5; (exit 7)\n"]);
    assert!(out.status.success(), "{out:?}");
    let out = srv.lb(&[
        "wait", "--pane", &id, "--until", "prompt", "--fresh", "-t", "15",
    ]);
    assert_eq!(out.status.code(), Some(7), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(text.contains("exit 7"), "{text}");
    let v = srv.json(&["attention"]);
    let rows = v["panes"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|p| p["pane"] == id.as_str() && p["attention"]["finished"] == 7),
        "{v}"
    );
    let out = srv.lb(&["attention", "ack", &id]);
    assert!(out.status.success(), "{out:?}");
    let v = srv.json(&["attention"]);
    assert!(
        v["panes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["pane"] != id.as_str()),
        "{v}"
    );
    let out = srv.lb(&["attention", "--all"]);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&id),
        "{out:?}"
    );
    let out = srv.lb(&["wait", &id, "--until", "prompt", "--fresh", "-t", "0.3"]);
    assert_eq!(out.status.code(), Some(124), "{out:?}");
}
