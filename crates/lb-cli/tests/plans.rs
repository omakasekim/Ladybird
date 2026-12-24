//! `lb plan`: DAG ordering, failure and skipping, retries, success criteria, timeouts, cancel,
//! server restart and runner resume, worktree tasks and the MCP plan tools. Real ladybirdd in a
//! temp home, shell commands and fake agents only.

mod common;
mod orch;

use common::{Mcp, Server, path_str};
use orch::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn __serve() {
    common::serve_if_asked()
}

fn write_plan(srv: &Server, name: &str, body: &str) -> PathBuf {
    let dir = srv.user.join("plans-src");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.toml"));
    std::fs::write(&p, body).unwrap();
    p
}

fn run_fg(srv: &Server, plan: &Path, extra: &[&str]) -> std::process::Output {
    let mut a = vec!["plan", "run", path_str(plan)];
    a.extend_from_slice(extra);
    lb_in(srv, &srv.user, &a, &[])
}

fn run_detached(srv: &Server, plan: &Path) -> String {
    let v = ok_json(
        &lb_in(
            srv,
            &srv.user,
            &["--json", "plan", "run", "--detach", path_str(plan)],
            &[],
        ),
        "plan run --detach",
    );
    v["id"].as_str().unwrap().to_string()
}

fn lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn pos(v: &[String], s: &str) -> usize {
    v.iter()
        .position(|x| x == s)
        .unwrap_or_else(|| panic!("{s} not in {v:?}"))
}

#[test]
fn dag_runs_in_dependency_order_with_hooks() {
    let srv = Server::start("plan-dag");
    let log = srv.user.join("order.log");
    let step = format!(
        "echo start-$LB_TASK >> {l}; sleep 0.4; echo end-$LB_TASK >> {l}",
        l = log.display()
    );
    let plan = write_plan(
        &srv,
        "dag",
        &format!(
            r#"
name = "dag"
[[task]]
id = "d"
command = "{step}"
depends_on = ["b", "c"]
[[task]]
id = "b"
command = "{step}"
depends_on = ["a"]
[[task]]
id = "c"
command = "{step}"
depends_on = ["a"]
[[task]]
id = "a"
command = "{step}"
"#
        ),
    );
    // Dry run: levels, nothing started.
    let dry = ok_json(
        &lb_in(
            &srv,
            &srv.user,
            &["--json", "plan", "run", "--dry-run", path_str(&plan)],
            &[],
        ),
        "dry run",
    );
    assert_eq!(dry["levels"], json!([["a"], ["b", "c"], ["d"]]));
    assert_eq!(srv.call("state.get", json!({}))["panes"], json!({}));

    let hooks = srv.user.join("hooks.log");
    let on_task = format!("echo $LB_TASK:$LB_STATE:$LB_EXIT >> {}", hooks.display());
    let on_done = format!("echo plan:$LB_PLAN:$LB_STATE >> {}", hooks.display());
    let out = run_fg(&srv, &plan, &["--on-task", &on_task, "--on-done", &on_done]);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        stderr(&out)
    );
    let table = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        table.contains("plan dag  succeeded  4/4 succeeded"),
        "{table}"
    );

    let v = lines(&log);
    assert!(pos(&v, "end-a") < pos(&v, "start-b"), "{v:?}");
    assert!(pos(&v, "end-a") < pos(&v, "start-c"), "{v:?}");
    assert!(pos(&v, "end-b") < pos(&v, "start-d"), "{v:?}");
    assert!(pos(&v, "end-c") < pos(&v, "start-d"), "{v:?}");
    // b and c ran in parallel.
    assert!(
        pos(&v, "start-c") < pos(&v, "end-b") && pos(&v, "start-b") < pos(&v, "end-c"),
        "{v:?}"
    );

    let st = plan_status(&srv, "dag");
    assert_eq!(st["state"], "succeeded");
    for t in ["a", "b", "c", "d"] {
        let tk = task(&st, t);
        assert_eq!(tk["state"], "succeeded", "{tk}");
        assert_eq!(tk["exit_code"], 0);
        assert_eq!(tk["label"], format!("dag.{t}"));
        // Panes stay for inspection, labelled plan.task.
        let pane = tk["pane"].as_str().unwrap();
        assert_eq!(srv.pane(pane)["label"], format!("dag.{t}"));
    }
    let h = lines(&hooks);
    for t in [
        "a:succeeded:0",
        "b:succeeded:0",
        "c:succeeded:0",
        "d:succeeded:0",
        "plan:dag:succeeded",
    ] {
        assert!(h.contains(&t.to_string()), "{t} in {h:?}");
    }

    // The same plan again gets a fresh id; ls lists both.
    let out = run_fg(&srv, &plan, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let ls = ok_json(
        &lb_in(&srv, &srv.user, &["--json", "plan", "ls"], &[]),
        "ls",
    );
    let ids: Vec<&str> = ls["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["dag", "dag-2"]);
}

#[test]
fn failures_skip_dependents_retries_and_criteria() {
    let srv = Server::start("plan-fail");
    let counter = srv.user.join("flaky.count");
    let flaky = srv.script(
        "flaky.sh",
        &format!(
            "#!/bin/sh\nn=$(cat {c} 2>/dev/null || echo 0)\nn=$((n+1))\necho $n > {c}\necho try $n\n[ $n -ge 2 ]\n",
            c = counter.display()
        ),
    );
    let plan = write_plan(
        &srv,
        "fail",
        &format!(
            r#"
name = "fail"
[[task]]
id = "flaky"
command = ["{flaky}"]
retries = 2

[[task]]
id = "bad"
command = "echo nope; exit 3"

[[task]]
id = "after-bad"
command = "echo should-not-run"
depends_on = ["bad"]

[[task]]
id = "after-after"
command = "true"
depends_on = ["after-bad", "flaky"]

[[task]]
id = "three-ok"
command = "exit 3"
success = {{ exit_code = [0, 3] }}

[[task]]
id = "re-ok"
command = "echo 'test result: ok. 12 passed'"
success = {{ regex = 'test result: ok\. \d+ passed' }}

[[task]]
id = "re-miss"
command = "echo 'test result: FAILED'"
success = {{ regex = "test result: ok" }}

[[task]]
id = "slow"
command = "sleep 30"
timeout = 1
"#,
            flaky = flaky.display()
        ),
    );
    let t = Instant::now();
    let out = run_fg(&srv, &plan, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(t.elapsed() < Duration::from_secs(20), "timeout enforced");
    let st = plan_status(&srv, "fail");
    assert_eq!(st["state"], "failed");

    let f = task(&st, "flaky");
    assert_eq!(f["state"], "succeeded", "{f}");
    assert_eq!(f["attempt"], 2);
    assert_eq!(f["history"].as_array().unwrap().len(), 1);
    assert_eq!(f["history"][0]["exit_code"], 1);
    assert!(
        f["history"][0]["tail"].as_str().unwrap().contains("try 1"),
        "{f}"
    );
    assert_eq!(lines(&counter), ["2"]);

    let b = task(&st, "bad");
    assert_eq!(b["state"], "failed");
    assert_eq!(b["exit_code"], 3);
    assert!(b["reason"].as_str().unwrap().contains("exit 3"), "{b}");
    assert!(
        b["reason"].as_str().unwrap().contains("nope"),
        "tail in reason: {b}"
    );
    assert_eq!(task(&st, "after-bad")["state"], "skipped");
    assert!(task(&st, "after-bad")["pane"].is_null(), "never started");
    assert_eq!(task(&st, "after-after")["state"], "skipped");
    assert_eq!(task(&st, "three-ok")["state"], "succeeded");
    assert_eq!(
        task(&st, "re-ok")["state"],
        "succeeded",
        "{}",
        task(&st, "re-ok")
    );
    let rm = task(&st, "re-miss");
    assert_eq!(rm["state"], "failed");
    assert!(rm["reason"].as_str().unwrap().contains("no match"), "{rm}");
    let slow = task(&st, "slow");
    assert_eq!(slow["state"], "failed");
    assert!(
        slow["reason"]
            .as_str()
            .unwrap()
            .contains("timed out after 1 s"),
        "{slow}"
    );
    assert!(
        srv.pane(slow["pane"].as_str().unwrap()).is_null(),
        "timed-out pane closed"
    );

    // Bad plans are rejected before anything runs.
    let bad = write_plan(
        &srv,
        "cyc",
        "[[task]]\nid='a'\ncommand='x'\ndepends_on=['b']\n[[task]]\nid='b'\ncommand='x'\ndepends_on=['a']\n",
    );
    let out = run_fg(&srv, &bad, &[]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("cycle"), "{}", stderr(&out));
}

#[test]
fn agent_tasks_judge_status_and_get_worktrees() {
    let srv = Server::start("plan-agent");
    let repo = repo(&srv, "repo");
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let cwdf = srv.user.join("agent.cwd");
    let plan = write_plan(
        &srv,
        "agents",
        &format!(
            r#"
name = "agents"
cwd = "{repo}"
[[task]]
id = "write"
agent = "claude"
bin = "{bin}"
prompt = "write the feature"
worktree = true
env = {{ FAKE_CWD_FILE = "{cwdf}" }}

[[task]]
id = "check"
command = "test -f README && git branch --show-current"
depends_on = ["write"]
success = {{ regex = "main" }}
"#,
            repo = repo.display(),
            bin = bin.display(),
            cwdf = cwdf.display()
        ),
    );
    let out = run_fg(&srv, &plan, &[]);
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        stderr(&out)
    );
    let st = plan_status(&srv, "agents");
    let w = task(&st, "write");
    assert_eq!(w["state"], "succeeded", "{w}");
    assert!(w["reason"].as_str().unwrap().contains("status done"), "{w}");
    let wt = w["worktree"]["path"].as_str().unwrap();
    assert_eq!(w["worktree"]["branch"], "lb/agents-write");
    assert_eq!(lines(&cwdf), [wt.to_string()], "agent ran in its worktree");
    let pane = srv.pane(w["pane"].as_str().unwrap());
    assert_eq!(pane["lineage"]["worktree"]["path"], wt);
    assert_eq!(pane["lineage"]["label"], "write");
    assert_eq!(pane["agent"], "claude");
    assert_eq!(task(&st, "check")["state"], "succeeded");
    // The worktree is finished like any agent's.
    let rep = ok_json(
        &lb_in(
            &srv,
            &repo,
            &["--json", "agent", "finish", "agents.write"],
            &[],
        ),
        "report",
    );
    assert_eq!(rep["branch"], "lb/agents-write");
}

#[test]
fn cancel_closes_running_panes() {
    let srv = Server::start("plan-cancel");
    let plan = write_plan(
        &srv,
        "cancel",
        "name = \"cancel\"\n[[task]]\nid = \"long\"\ncommand = \"sleep 60\"\n[[task]]\nid = \"next\"\ncommand = \"true\"\ndepends_on = [\"long\"]\n",
    );
    let id = run_detached(&srv, &plan);
    assert_eq!(id, "cancel");
    let st = plan_until(&srv, &id, 15, "long running", |s| {
        task(s, "long")["state"] == "running"
    });
    let mut guard = RunnerGuard(st["runner_pid"].as_u64());
    let pane = task(&st, "long")["pane"].as_str().unwrap().to_string();
    assert_eq!(st["runner_alive"], true);

    let v = ok_json(
        &lb_in(&srv, &srv.user, &["--json", "plan", "cancel", &id], &[]),
        "cancel",
    );
    assert_eq!(v["state"], "cancelled");
    let st = plan_status(&srv, &id);
    assert_eq!(task(&st, "long")["state"], "cancelled");
    assert_eq!(task(&st, "next")["state"], "cancelled");
    assert!(srv.pane(&pane).is_null(), "pane closed");
    let pid = guard.0.take().unwrap();
    srv.until(10, "runner exits", || (!pid_alive(pid)).then_some(()));
    // Cancelling a finished plan is a no-op.
    let v = ok_json(
        &lb_in(&srv, &srv.user, &["--json", "plan", "cancel", &id], &[]),
        "cancel again",
    );
    assert_eq!(v["state"], "cancelled");

    // With no runner alive, cancel cleans up by itself.
    let id2 = run_detached(&srv, &plan);
    let st = plan_until(&srv, &id2, 15, "long running", |s| {
        task(s, "long")["state"] == "running"
    });
    let pid = st["runner_pid"].as_u64().unwrap();
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
    srv.until(10, "runner dead", || (!pid_alive(pid)).then_some(()));
    let pane = task(&st, "long")["pane"].as_str().unwrap().to_string();
    let v = ok_json(
        &lb_in(&srv, &srv.user, &["--json", "plan", "cancel", &id2], &[]),
        "cancel dead",
    );
    assert_eq!(v["state"], "cancelled");
    assert!(srv.pane(&pane).is_null());
}

#[test]
fn survives_server_restart_and_runner_death() {
    let mut srv = Server::start("plan-restart");
    let runs = srv.user.join("runs.log");
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let plan = write_plan(
        &srv,
        "rs",
        &format!(
            r#"
name = "rs"
[[task]]
id = "cmd"
command = "echo run >> {runs}; sleep 3; echo finished"
[[task]]
id = "agent"
agent = "claude"
bin = "{bin}"
env = {{ FAKE_WORK = "30" }}
[[task]]
id = "last"
command = "true"
depends_on = ["cmd", "agent"]
"#,
            runs = runs.display(),
            bin = bin.display()
        ),
    );
    let id = run_detached(&srv, &plan);
    let st = plan_until(&srv, &id, 15, "both running", |s| {
        task(s, "cmd")["state"] == "running" && task(s, "agent")["state"] == "running"
    });
    let _guard = RunnerGuard(st["runner_pid"].as_u64());
    let agent_pane = task(&st, "agent")["pane"].as_str().unwrap().to_string();
    srv.until(10, "cmd started", || {
        (!lines(&runs).is_empty()).then_some(())
    });

    // Restart the server under the running plan.
    srv.restart();
    let st = plan_until(&srv, &id, 40, "plan done after restart", |s| {
        s["state"] != "running"
    });
    assert_eq!(st["state"], "succeeded", "{st:#}");
    // The command ran again (a rerun, not a retry); the agent resumed in its own pane.
    assert_eq!(lines(&runs), ["run", "run"]);
    let c = task(&st, "cmd");
    assert_eq!(c["attempt"], 1);
    assert!(
        c["history"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("server restarted"),
        "{c}"
    );
    let a = task(&st, "agent");
    assert_eq!(a["pane"], agent_pane.as_str(), "same pane, resumed");
    assert!(a["reason"].as_str().unwrap().contains("status done"), "{a}");
    assert!(srv.capture(&agent_pane).contains("resumed"));

    // The runner dies mid-plan; `lb plan resume` picks it up.
    let plan2 = write_plan(
        &srv,
        "rd",
        "name = \"rd\"\n[[task]]\nid = \"one\"\ncommand = \"sleep 2\"\n[[task]]\nid = \"two\"\ncommand = \"true\"\ndepends_on = [\"one\"]\n",
    );
    let id2 = run_detached(&srv, &plan2);
    let st = plan_until(&srv, &id2, 15, "one running", |s| {
        task(s, "one")["state"] == "running"
    });
    let pid = st["runner_pid"].as_u64().unwrap();
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
    srv.until(10, "runner dead", || (!pid_alive(pid)).then_some(()));
    let text =
        String::from_utf8_lossy(&lb_in(&srv, &srv.user, &["plan", "status", &id2], &[]).stdout)
            .into_owned();
    assert!(text.contains("lb plan resume rd"), "{text}");
    let one_pane = task(&st, "one")["pane"].clone();
    let out = lb_in(&srv, &srv.user, &["plan", "resume", &id2], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let st = plan_status(&srv, &id2);
    assert_eq!(st["state"], "succeeded");
    assert_eq!(
        task(&st, "one")["pane"],
        one_pane,
        "kept watching the same pane"
    );
    assert_eq!(task(&st, "one")["attempt"], 1);
}

fn kill9(pid: u64) {
    let _ = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
}

/// The runner is killed again and again while git makes the worktrees (a hook makes that take a
/// while) and while the agents start.
#[test]
fn a_runner_killed_while_starting_makes_no_doubles() {
    let srv = Server::start("plan-doubles");
    let repo = repo(&srv, "repo");
    use std::os::unix::fs::PermissionsExt;
    let hook = repo.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nsleep 0.4\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The agents work until all the kills below are over: on a busy machine no fixed time was
    // long enough, the plan was done and there was no runner left to kill.
    let bin = srv.script("fake-agent", FAKE_AGENT_DONE);
    let over = srv.user.join("over");
    let mine = srv.call("run", json!({ "command": ["sleep", "600"] }));
    let task_toml = |id: &str| {
        format!(
            "[[task]]\nid = \"{id}\"\nagent = \"claude\"\nbin = \"{}\"\nprompt = \"go\"\nworktree = true\ncwd = \"{}\"\nenv = {{ FAKE_HOLD = \"{}\" }}\n",
            bin.display(),
            repo.display(),
            over.display()
        )
    };
    let plan = write_plan(
        &srv,
        "dd",
        &format!(
            "name = \"dd\"\nmax_parallel = 2\n{}{}",
            task_toml("a"),
            task_toml("b")
        ),
    );
    let id = run_detached(&srv, &plan);
    let mut old = None;
    for ms in [120, 330, 520, 700, 60] {
        let pid = srv.until(15, "a runner", || {
            let st = plan_status(&srv, &id);
            (st["runner_alive"] == true)
                .then(|| st["runner_pid"].as_u64())
                .flatten()
                .filter(|p| old != Some(*p))
        });
        old = Some(pid);
        std::thread::sleep(Duration::from_millis(ms));
        kill9(pid);
        srv.until(10, "runner dead", || (!pid_alive(pid)).then_some(()));
        // Two at the same time: only one becomes the runner.
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    lb_in(&srv, &srv.user, &["plan", "resume", &id, "--detach"], &[]);
                });
            }
        });
    }
    std::fs::write(&over, "").unwrap();
    let st = plan_until(&srv, &id, 40, "the plan is done", |s| {
        s["state"] != "running"
    });
    assert_eq!(st["state"], "succeeded", "{st:#}");
    for t in ["a", "b"] {
        let t = task(&st, t);
        assert_eq!(t["attempt"], 1, "{t:#}");
        assert!(t.get("history").is_none(), "{t:#}");
        assert!(t.get("starting").is_none(), "{t:#}");
    }
    assert_eq!(task(&st, "a")["worktree"]["name"], "dd-a");
    assert_eq!(task(&st, "b")["worktree"]["name"], "dd-b");
    let n = git(&srv, &repo, &["worktree", "list"]).lines().count();
    assert_eq!(n, 3, "the main checkout and one each");
    let s = srv.call("state.get", json!({}));
    assert_eq!(s["panes"].as_object().unwrap().len(), 3);
    // Tasks that start do not move the user's focus.
    let s = &s["sessions"][0];
    assert_eq!(s["active_tab"], s["tabs"][0]["id"]);
    assert_eq!(s["tabs"][0]["layout"]["pane"], mine["pane"]["id"]);
}

/// A program that the killed runner was just starting still has a copy of its lock.
#[test]
fn a_lock_that_outlives_the_runner_for_a_moment_does_not_stop_a_resume() {
    let srv = Server::start("plan-lock");
    let go = srv.user.join("go");
    let plan = write_plan(
        &srv,
        "lk",
        &format!(
            "name = \"lk\"\n[[task]]\nid = \"a\"\ncommand = \"while [ ! -e {} ]; do sleep 0.1; done\"\n",
            go.display()
        ),
    );
    let id = run_detached(&srv, &plan);
    let pid = srv.until(15, "a runner", || {
        let st = plan_status(&srv, &id);
        (task(&st, "a")["state"] == "running")
            .then(|| st["runner_pid"].as_u64())
            .flatten()
    });
    kill9(pid);
    srv.until(10, "runner dead", || (!pid_alive(pid)).then_some(()));
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .open(srv.home.join("plans").join(format!("{id}.lock")))
        .unwrap();
    lock.lock().unwrap();
    std::fs::write(&go, "").unwrap();
    let out = std::thread::scope(|s| {
        s.spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            drop(lock);
        });
        lb_in(&srv, &srv.user, &["plan", "resume", &id], &[])
    });
    assert!(out.status.success(), "{out:?}");
}

/// An agent that never says anything about its state (no OSC 7711). Cut off by a restart it only
/// shows its conversation again; that is not a finished task.
#[test]
fn an_agent_cut_off_by_a_restart_is_not_done() {
    let mut srv = Server::start("plan-cut");
    let bin = srv.script(
        "quiet-agent",
        r#"#!/bin/bash
case " $* " in
  *" --continue "*)
    echo 'the conversation so far'
    read -r x
    sleep 1; echo "on it: $x"; echo yes > "$HOME/finished" ;;
  *) while :; do echo thinking; sleep 0.5; done ;;
esac
sleep 600
"#,
    );
    let plan = write_plan(
        &srv,
        "cut",
        &format!(
            "name = \"cut\"\n[[task]]\nid = \"think\"\nagent = \"claude\"\nbin = \"{}\"\nprompt = \"go\"\n[[task]]\nid = \"next\"\ncommand = \"cat finished\"\ncwd = \"{}\"\ndepends_on = [\"think\"]\n",
            bin.display(),
            srv.user.display()
        ),
    );
    let id = run_detached(&srv, &plan);
    let st = plan_until(&srv, &id, 15, "thinking", |s| {
        task(s, "think")["state"] == "running"
    });
    let _guard = RunnerGuard(st["runner_pid"].as_u64());
    let pane = task(&st, "think")["pane"].as_str().unwrap().to_string();
    srv.until(10, "output", || {
        srv.capture(&pane).contains("thinking").then_some(())
    });
    srv.restart();
    srv.until(20, "looks done", || {
        (srv.pane(&pane)["status"]["state"] == "done").then_some(())
    });
    let st = plan_until(&srv, &id, 10, "the user is asked", |s| {
        task(s, "think")["reason"].is_string()
    });
    let t = task(&st, "think");
    assert_eq!(t["state"], "running");
    assert!(
        t["reason"].as_str().unwrap().contains("tell it to go on"),
        "{t}"
    );
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(task(&plan_status(&srv, &id), "next")["state"], "pending");
    ok_json(
        &srv.lb(&["--json", "send", &pane, "go on", "--enter"]),
        "send",
    );
    let st = plan_until(&srv, &id, 25, "the plan is done", |s| {
        s["state"] != "running"
    });
    assert_eq!(st["state"], "succeeded", "{st:#}");
}

/// A runner that dies must not look alive to the `lb mcp` that started it.
#[test]
fn mcp_notices_that_its_runner_died() {
    let srv = Server::start("plan-zombie");
    let env = git_env(&srv);
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut m = Mcp::start(&srv, &[], &env);
    let mut call = |id: i64, name: &str, args: Value| {
        let p = json!({ "name": name, "arguments": args, "_meta": meta });
        m.request(json!(id), "tools/call", p)["result"]["structuredContent"].clone()
    };
    let plan = "name = \"z\"\n[[task]]\nid = \"a\"\ncommand = \"sleep 60\"\n";
    call(
        1,
        "plan_run",
        json!({ "plan": plan, "cwd": path_str(&srv.user) }),
    );
    let st = plan_until(&srv, "z", 15, "running", |s| {
        task(s, "a")["state"] == "running"
    });
    let pid = st["runner_pid"].as_u64().unwrap();
    kill9(pid);
    srv.until(5, "it is not left as a zombie", || {
        (!pid_alive(pid)).then_some(())
    });
    assert_eq!(
        call(2, "plan_status", json!({ "id": "z" }))["runner_alive"],
        false
    );
    let t = Instant::now();
    assert_eq!(
        call(3, "plan_cancel", json!({ "id": "z" }))["state"],
        "cancelled"
    );
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(m.finish().success());
}

#[test]
fn mcp_plan_tools() {
    let srv = Server::start("plan-mcp");
    let env = git_env(&srv);
    let env_ref: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    let mut m = Mcp::start(&srv, &[], &env_ref);
    let call = |m: &mut Mcp, id: i64, name: &str, args: Value| -> Value {
        let r = m.request(
            json!(id),
            "tools/call",
            json!({ "name": name, "arguments": args, "_meta": meta }),
        );
        assert!(r.get("error").is_none(), "{r}");
        r["result"].clone()
    };
    let plan = "name = \"mcp\"\n[[task]]\nid = \"a\"\ncommand = \"echo hi\"\n[[task]]\nid = \"b\"\ncommand = \"sleep 60\"\ndepends_on = [\"a\"]\n";
    let r = call(
        &mut m,
        1,
        "plan_run",
        json!({ "plan": plan, "cwd": path_str(&srv.user) }),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["id"], "mcp");
    let t = Instant::now();
    loop {
        let r = call(&mut m, 2, "plan_status", json!({ "id": "mcp" }));
        let s = &r["structuredContent"];
        if task(s, "b")["state"] == "running" {
            assert_eq!(task(s, "a")["state"], "succeeded");
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "{s}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let r = call(&mut m, 3, "plan_cancel", json!({ "id": "mcp" }));
    assert_eq!(r["structuredContent"]["state"], "cancelled", "{r}");
    // A bad plan is a tool error the model can read.
    let r = call(
        &mut m,
        4,
        "plan_run",
        json!({ "plan": "[[task]]\nid='x'\n" }),
    );
    assert_eq!(r["isError"], true);
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("needs command or agent")
    );
    assert!(m.finish().success());

    // Read-only still has plan_status.
    let mut ro = Mcp::start(&srv, &["--read-only"], &env_ref);
    let r = ro.request(
        json!(1),
        "tools/call",
        json!({ "name": "plan_status", "arguments": {}, "_meta": meta }),
    );
    assert_eq!(r["result"]["structuredContent"]["id"], "mcp", "{r}");
    assert!(ro.finish().success());
}
