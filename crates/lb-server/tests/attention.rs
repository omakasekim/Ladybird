//! Attention (v0.6, docs/attention.md) against a real ladybirdd: OSC 133 prompt, input prompt,
//! stall, finished/unread, ack, `wait { until, fresh }`, agent approval and `attention.list`.

mod common;
use common::*;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

fn attention(c: &mut Client, id: &str) -> Value {
    let st = c.call("state.get", json!({}));
    st["panes"][id]
        .get("attention")
        .cloned()
        .unwrap_or(json!({}))
}

fn wait_attn(c: &mut Client, id: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let t = Instant::now();
    loop {
        let a = attention(c, id);
        if f(&a) {
            return a;
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "{what}: attention of {id} is {a}"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn shell_prompt_input_stall_finish_and_wait() {
    let home = Home::new("attn");
    std::fs::write(
        home.dir.join("init.lua"),
        "ladybird.set { attention = { input_after = 0.3, stall_after = 1.0 } }\n",
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    wait_attn(&mut c, &id, "first prompt", |a| a["need"] == "prompt");

    // A command asking for input.
    c.call(
        "pane.input",
        json!({ "target": id, "data": "printf 'Your name: '; read x\n" }),
    );
    wait_attn(&mut c, &id, "input prompt", |a| a["need"] == "input");
    c.call("pane.input", json!({ "target": id, "data": "lb\n" }));
    let a = wait_attn(&mut c, &id, "finished", |a| a["need"] == "prompt");
    assert_eq!(a["finished"], 0, "{a}");

    // ack clears finished and unread.
    c.call("attention.ack", json!({ "target": id }));
    let a = attention(&mut c, &id);
    assert!(
        a.get("finished").is_none() && a.get("unread").is_none(),
        "{a}"
    );

    // A quiet command: stalled after stall_after.
    c.call("pane.input", json!({ "target": id, "data": "sleep 3\n" }));
    wait_attn(&mut c, &id, "stalled", |a| a["need"] == "stalled");
    // wait until=prompt fresh returns once it ends, with its exit code.
    let w = c.call(
        "wait",
        json!({ "target": id, "until": "prompt", "fresh": true, "timeout_s": 10 }),
    );
    assert_eq!(w["attention"]["need"], "prompt", "{w}");
    assert_eq!(w["attention"]["finished"], 0, "{w}");

    // fresh ignores the prompt that is already there; a failing command ends it.
    let w = c.call_raw(
        "wait",
        json!({ "target": id, "until": "prompt", "fresh": true, "timeout_s": 0.3 }),
    );
    assert_eq!(w["error"]["message"], "timeout", "{w}");
    c.call("pane.input", json!({ "target": id, "data": "false\n" }));
    let w = c.call(
        "wait",
        json!({ "target": id, "until": "prompt", "fresh": true, "timeout_s": 10 }),
    );
    assert_eq!(w["attention"]["finished"], 1, "{w}");
    // `lb send` then `lb wait --fresh`: a command that is over before the wait arrives counts
    // (once: the wait after it is about the next command).
    c.call("pane.input", json!({ "target": id, "data": "(exit 7)\n" }));
    wait_attn(&mut c, &id, "quick command", |a| a["finished"] == 7);
    let p = json!({ "target": id, "until": "prompt", "fresh": true, "timeout_s": 1 });
    let w = c.call("wait", p.clone());
    assert_eq!(w["attention"]["finished"], 7, "{w}");
    let w = c.call_raw("wait", p);
    assert_eq!(w["error"]["message"], "timeout", "{w}");
    let w = c.call(
        "wait",
        json!({ "target": id, "until": "idle", "timeout_s": 10 }),
    );
    assert_ne!(w["status"]["state"], "working", "{w}");
    let e = c.call_raw("wait", json!({ "target": id, "until": "soon" }));
    assert_eq!(e["error"]["code"], "bad_request");

    let l = c.call("attention.list", json!({}));
    let row = l["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pane"] == id.as_str())
        .cloned()
        .unwrap();
    assert_eq!(row["session"], r["session"]["id"]);
    assert!(row["elapsed_s"].as_u64().is_some(), "{row}");
}

#[test]
fn agent_approval_bell_and_list() {
    let home = Home::new("attnag");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let script = "printf 'Edit src/main.rs\\r\\n'; sleep 0.2; \
                  printf 'Do you want to proceed?\\r\\n\\342\\235\\257 1. Yes\\r\\n  2. No\\r\\n'; sleep 30";
    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", script], "label": "fake-claude", "agent": "claude" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let a = wait_attn(&mut c, &id, "approval", |a| a["need"] == "approval");
    assert!(a["since"].as_u64().unwrap() > 0, "{a}");
    let l = c.call("attention.list", json!({ "agents": true, "needs": true }));
    let rows = l["panes"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{l}");
    assert_eq!(rows[0]["last_line"], "Do you want to proceed?", "{l}");
    assert_eq!(rows[0]["agent"], "claude");
    assert_eq!(rows[0]["state"], "waiting");
    let w = c.call(
        "wait",
        json!({ "target": id, "until": "prompt", "timeout_s": 5 }),
    );
    assert_eq!(w["attention"]["need"], "approval");

    // A shell pane is not an agent: agents=true leaves it out.
    let r2 = c.call(
        "run",
        json!({ "command": ["sh", "-c", "printf 'ding\\a'; sleep 30"], "label": "bell" }),
    );
    let id2 = r2["pane"]["id"].as_str().unwrap().to_string();
    let a = wait_attn(&mut c, &id2, "bell", |a| a["bell"] == true);
    assert_eq!(a["need"], "bell", "{a}");
    c.call("pane.input", json!({ "target": id2, "data": "x" }));
    wait_attn(&mut c, &id2, "bell cleared by input", |a| {
        a.get("bell").is_none()
    });
    let l = c.call("attention.list", json!({ "agents": true }));
    assert!(
        l["panes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["pane"] != id2.as_str()),
        "{l}"
    );
}

/// `attention.answer` with a line of text: typed, then Enter on its own.
#[test]
fn a_question_is_answered_with_a_line() {
    let home = Home::new("attnask");
    std::fs::write(
        home.dir.join("init.lua"),
        "ladybird.set { attention = { input_after = 0.3 } }\n",
    )
    .unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call("session.create", json!({}));
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    wait_attn(&mut c, &id, "first prompt", |a| a["need"] == "prompt");
    let ask = |c: &mut Client| {
        // The question may be recognized by its words, or by its line that waits.
        wait_attn(c, &id, "question", |a| {
            a["need"] == "input" || a["need"] == "approval"
        });
        let l = c.call("attention.list", json!({ "needs": true }));
        l["panes"][0]["ask"].clone()
    };
    // Nothing is asked at a shell's prompt.
    let l = c.call("attention.list", json!({}));
    assert!(l["panes"][0].get("ask").is_none(), "{l}");

    c.call(
        "pane.input",
        json!({ "target": id, "data": "printf 'Overwrite? [y/N] '; read x; echo \"<$x>\"\n" }),
    );
    let a = ask(&mut c);
    assert_eq!(a["choices"][0]["key"], "y", "{a}");
    assert_eq!((&a["text"], &a["secret"]), (&json!(true), &json!(false)));
    c.call(
        "attention.answer",
        json!({ "target": id, "ask": a["id"], "choice": "y" }),
    );
    c.wait_text(&id, "<y>", 10);
    wait_attn(&mut c, &id, "answered", |a| a["need"] == "prompt");

    c.call(
        "pane.input",
        json!({ "target": id, "data": "printf 'Password: '; stty -echo; read p; stty echo; echo \"<$p>\"\n" }),
    );
    let a = ask(&mut c);
    assert_eq!(
        (&a["secret"], &a["choices"]),
        (&json!(true), &json!([])),
        "{a}"
    );
    let e = c.call_raw(
        "attention.answer",
        json!({ "target": id, "ask": a["id"], "text": "x\u{1b}[A" }),
    );
    assert_eq!(e["error"]["code"], "bad_request", "{e}");
    c.call(
        "attention.answer",
        json!({ "target": id, "ask": a["id"], "text": "열려라 참깨" }),
    );
    c.wait_text(&id, "<열려라 참깨>", 10);
}

/// A shell that was only opened is idle, and there is nothing new in it: not in the state, not in any
/// event, with shell integration or without.
#[test]
fn a_fresh_shell_is_idle_from_the_start() {
    for integration in [true, false] {
        let home = Home::new("attnfresh");
        std::fs::write(
            home.dir.join("init.lua"),
            format!("ladybird.set {{ shell_integration = {integration} }}\n"),
        )
        .unwrap();
        let srv = Server::start(&home);
        let mut watch = srv.client();
        watch.call("events.subscribe", json!({ "kinds": ["pane.status"] }));
        let mut c = srv.client();
        let r = c.call("run", json!({ "command": ["/bin/sh"] }));
        let id = r["pane"]["id"].as_str().unwrap().to_string();
        if integration {
            let r = c.call("session.create", json!({}));
            let id = r["pane"]["id"].as_str().unwrap().to_string();
            wait_attn(&mut c, &id, "first prompt", |a| a["need"] == "prompt");
        }
        // Longer than the quiet time after which "working" ends by itself.
        std::thread::sleep(Duration::from_millis(4600));
        let st = c.call("state.get", json!({}));
        for (id, p) in st["panes"].as_object().unwrap() {
            assert_eq!(p["status"]["state"], "idle", "{id}: {p}");
            assert_eq!(p["attention"].get("unread"), None, "{id}: {p}");
        }
        watch
            .s
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        while let Some(f) = watch.backlog.pop_front().or_else(|| watch.try_read_frame()) {
            if let Frame::Json(e) = f {
                assert_ne!(e["data"]["status"]["state"], "working", "{e}");
            }
        }
        // It still works when it is told to.
        c.call(
            "pane.input",
            json!({ "target": id, "data": "sleep 1; echo do; sleep 1; echo ne\n" }),
        );
        let t = Instant::now();
        while c.call("state.get", json!({}))["panes"][&id]["status"]["state"] != "working" {
            assert!(t.elapsed() < Duration::from_secs(5), "never at work");
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

/// "Waits since" is about the question on the screen, not about the first of several.
#[test]
fn a_second_question_waits_from_its_own_time() {
    let home = Home::new("attntwo");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let ask = "printf '\\033[2J\\033[Hrm %s\\nDo you want to proceed?\\n\\342\\235\\257 1. Yes\\n  2. No\\n'";
    let script = format!(
        "stty -icanon -echo min 1; {ask} a; dd bs=1 count=1 2>/dev/null >/dev/null; {ask} b; sleep 60"
    );
    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", script], "agent": "claude" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let row = |c: &mut Client, want: &str| {
        let t = Instant::now();
        loop {
            let l = c.call("attention.list", json!({ "needs": true }));
            let p = l["panes"][0].clone();
            if p["ask"]["lines"][0] == want {
                return p;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no {want:?}: {l}");
            std::thread::sleep(Duration::from_millis(40));
        }
    };
    let first = row(&mut c, "rm a");
    std::thread::sleep(Duration::from_millis(2200));
    c.call(
        "attention.answer",
        json!({ "target": id, "ask": first["ask"]["id"], "choice": "1" }),
    );
    row(&mut c, "rm b");
    let t = Instant::now();
    loop {
        let p = row(&mut c, "rm b");
        let since = |p: &Value| p["since"].as_u64().unwrap();
        let need = |p: &Value| p["attention"]["since"].as_u64().unwrap();
        if since(&p) >= since(&first) + 2 && need(&p) >= need(&first) + 2 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(5), "{first}\n{p}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// A question is seen as soon as it is there, also when the server had another pane to look at in a
/// few seconds and slept until then.
#[test]
fn a_question_is_seen_at_once_whatever_other_panes_do() {
    let home = Home::new("attnsoon");
    let srv = Server::start(&home);
    let mut c = srv.client();
    let script = "stty -icanon -echo min 1; printf 'First? [y/n]'; dd bs=1 count=1 2>/dev/null >/dev/null; printf '\\033[2J\\033[HSecond? [y/n]'; sleep 60";
    let r = c.call(
        "run",
        json!({ "command": ["sh", "-c", script], "agent": "claude" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    let asks = |c: &mut Client, want: &str| {
        let t = Instant::now();
        while c.call("state.get", json!({}))["panes"][&id]["status"]["reason"] != want {
            assert!(t.elapsed() < Duration::from_secs(10), "no {want:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        t.elapsed()
    };
    asks(&mut c, "First? [y/n]");
    // Works until it has been quiet for three seconds.
    c.call(
        "run",
        json!({ "command": ["sh", "-c", "echo hi; sleep 60"] }),
    );
    std::thread::sleep(Duration::from_millis(700));
    c.call("pane.input", json!({ "target": id, "data": "y" }));
    let took = asks(&mut c, "Second? [y/n]");
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

/// The program of an agent pane is not there any more after a restart. A shell starts in its place, and
/// counts as one: it is idle at its prompt, and its commands can fail or wait for input.
#[test]
fn a_shell_in_the_place_of_a_missing_agent_is_a_shell() {
    let home = Home::new("attngone");
    let agent = home.dir.join("user/agent");
    std::fs::write(&agent, "#!/bin/sh\necho at work\nexec sleep 600\n").unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    // No agent that may be installed on this computer can be found, whatever is resumed.
    let path = [("PATH", Some("/usr/bin:/bin"))];
    let mut srv = Server::start_env(&home, &[], &path);
    let mut c = srv.client();
    let resume = json!([agent, "--continue"]);
    let r = c.call(
        "run",
        json!({ "command": [agent], "resume": resume, "agent": "claude" }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    assert_eq!(r["pane"]["resume"], resume);
    c.wait_text(&id, "at work", 10);
    drop(c);
    srv.stop();
    std::fs::remove_file(&agent).unwrap();

    let srv = Server::start_env(&home, &[], &path);
    let mut c = srv.client();
    c.wait_text(&id, "could not start", 10);
    let st = c.call("state.get", json!({}));
    assert_eq!(st["panes"][&id]["agent"], Value::Null, "{st}");
    wait_attn(&mut c, &id, "the shell's prompt", |a| a["need"] == "prompt");
    c.call("pane.input", json!({ "target": id, "data": "false\n" }));
    wait_attn(&mut c, &id, "its command", |a| a["finished"] == 1);
}

/// A program that reports its state with OSC 7501, as Claude Code does: it asks whether the terminal knows that,
/// and is then believed, however quiet it is and whatever a pane with an agent otherwise looks like.
#[test]
fn an_agent_that_reports_its_state() {
    let home = Home::new("reports");
    let agent = home.dir.join("claude");
    // "Overwrite config.toml?"; then a minute of thinking would begin.
    std::fs::write(
        &agent,
        "#!/bin/sh
stty raw -echo
printf '\\033]7501;?\\033\\\\'
got=$(dd bs=1 count=80 2>/dev/null | tr '\\033' E)
stty sane
echo \"got $got\"
printf '\\033]7501;state=blocked:kind=question:app=demo:msg=T3ZlcndyaXRlIGNvbmZpZy50b21sPw==\\033\\\\'
read x
printf '\\033]7501;state=working\\033\\\\'
echo thinking
read x
printf '\\033]7501;state=done:msg=QWxsIHdyaXR0ZW4=\\033\\\\'
read x
",
    )
    .unwrap();
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let srv = Server::start(&home);
    let mut c = srv.client();
    let r = c.call(
        "session.create",
        json!({ "command": [agent.to_str().unwrap()] }),
    );
    let id = r["pane"]["id"].as_str().unwrap().to_string();
    c.wait_text(
        &id,
        "got E]7501;?:states=idle,working,done,blocked,error",
        10,
    );
    wait_attn(&mut c, &id, "the question", |a| a["need"] == "input");
    let status = |c: &mut Client| c.call("state.get", json!({}))["panes"][&id]["status"].clone();
    let s = status(&mut c);
    assert_eq!(
        (&s["state"], &s["reason"], &s["source"]),
        (
            &json!("waiting"),
            &json!("Overwrite config.toml?"),
            &json!("protocol")
        ),
        "{s}"
    );
    let enter = json!({ "target": id, "data": "\r" });
    c.call("pane.input", enter.clone());
    wait_attn(&mut c, &id, "at work", |a| a.get("need").is_none());
    // Longer than the silence after which an agent is taken to be done.
    std::thread::sleep(Duration::from_millis(4600));
    let s = status(&mut c);
    assert_eq!(s["state"], "working", "{s}");
    c.call("pane.input", enter);
    wait_attn(&mut c, &id, "done", |a| a["unread"] == true);
    let s = status(&mut c);
    assert_eq!(
        (&s["state"], &s["reason"]),
        (&json!("done"), &json!("All written")),
        "{s}"
    );
}
