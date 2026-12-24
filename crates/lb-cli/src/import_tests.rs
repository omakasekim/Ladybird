//! What becomes of recorded snapshots of herdr (tests/fixtures/herdr): the plan, its words, and the
//! documents it is made from. tests/import_herdr.rs makes them with a real server.

use super::*;
use lb_common::testdir::TestDir;

const EMPTY: &str = include_str!("../tests/fixtures/herdr/empty.json");
const WORK: &str = include_str!("../tests/fixtures/herdr/work.json");
const AGENTS_OF_HERDR: &str = include_str!("../tests/fixtures/herdr/agents.json");
/// The only folder of the snapshots that is not there.
const GONE: &str = "/Users/demo/code/old";
const API: &str = "/Users/demo/code/api";
/// Conversations in `WORK`.
const CLAUDES: &str = "0b5c7a52-3d1e-4c5f-9a77-0d6b1c9e2f11";
const CODEXS: &str = "0199a213-81c0-7800-8aa1-bbab2a035a53";

fn herd(s: &str) -> Herd {
    changed(s, |_| {})
}

/// The recorded snapshot with changes.
fn changed(s: &str, change: impl FnOnce(&mut Value)) -> Herd {
    let mut v: Value = serde_json::from_str(s).unwrap();
    change(&mut v["result"]["snapshot"]);
    Herd::read(&v, &mut |_| None).unwrap()
}

/// `WORK`, but the codex whose conversation is not known has a folder of its own. Beside the other
/// one it could be at work on that one's.
fn apart() -> Herd {
    changed(WORK, |s| {
        for k in ["cwd", "foreground_cwd"] {
            s["panes"][3][k] = json!(format!("{API}/web"));
        }
    })
}

fn opts(live: bool, run: bool) -> Opts<'static> {
    Opts {
        live,
        run,
        new: false,
        origin: ORIGIN.into(),
        rule: &|_| None,
        is_folder: &|f| f != GONE,
        real: &|f| PathBuf::from(f.replacen("/link/", "/Users/demo/", 1)),
    }
}

/// Nothing imported yet, no other herdr, and nothing known about what is in front.
fn nobody() -> World {
    World {
        here: Here::default(),
        own: None,
        others: Ok(Vec::new()),
        fronts: HashMap::new(),
    }
}

fn front(id: &str, front: Front) -> World {
    World {
        fronts: HashMap::from([(id.to_string(), front)]),
        ..nobody()
    }
}

fn program(name: &str) -> Front {
    Front::Program(name.into())
}

fn all(h: &Herd) -> HashSet<String> {
    choose(h, &[]).unwrap()
}

fn planned(o: &Opts, w: &World, h: &Herd) -> Plan {
    plan(o, w, h, &all(h))
}

fn pane<'a>(p: &'a Plan, id: &str) -> &'a PanePlan {
    p.panes()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("no pane {id}"))
}

fn typed(p: &PanePlan) -> String {
    p.go.as_ref().map(Go::typed).unwrap_or_default()
}

/// `state.get` of a server that has these panes, each in a tab of the session s1.
fn state(session: &str, panes: &[Value]) -> Value {
    let tabs: Vec<Value> = panes
        .iter()
        .enumerate()
        .map(|(i, p)| json!({ "id": format!("t{i}"), "layout": { "pane": p["id"] } }))
        .collect();
    let map: serde_json::Map<String, Value> = panes
        .iter()
        .map(|p| (str_of(p, "id").to_string(), p.clone()))
        .collect();
    json!({
        "sessions": [{ "id": "s1", "name": session, "tabs": tabs }],
        "panes": map,
    })
}

/// A shell that an earlier import made.
fn imported(id: &str, mark: &str, workspace: &str, folder: &str) -> Value {
    json!({
        "id": id, "cwd": folder, "command": ["/bin/zsh"],
        "lineage": { "parent": mark, "origin": "herdr", "label": workspace, "forked_at": 1 },
    })
}

fn with_here(state: &Value) -> World {
    World {
        here: Here::read(state, ORIGIN),
        ..nobody()
    }
}

fn text_of(doc: &Value, pane: &str) -> String {
    let b = doc["panes"][pane]["scrollback_b64"].as_str().unwrap_or("");
    let b = base64::engine::general_purpose::STANDARD.decode(b).unwrap();
    String::from_utf8(b).unwrap()
}

fn doc_of(o: &Opts, s: &SpacePlan) -> Value {
    document(o, s, &s.tabs, s.active, Some(Path::new("/Users/demo")))
}

#[test]
fn what_is_known_of_the_server_is_right() {
    assert_eq!(MAX_TABS, lb_server::tree::MAX_IMPORT_TABS);
    assert_eq!(MAX_PANES, lb_server::tree::MAX_IMPORT_PANES);
    assert_eq!(IMPORTED, lb_server::tree::IMPORTED);
}

// ------------------------------------------------------------------ agents

#[test]
fn every_agent_goes_on_with_its_own_conversation() {
    let id = |n: u8| format!("000000{n:02}-1111-4222-8333-444444444444");
    let file = "/Users/demo/.pi/agent/sessions/2026-12-24_abc.jsonl";
    let want = [
        ("claude", format!("claude --resume {}", id(1))),
        ("codex", format!("codex resume {}", id(2))),
        ("copilot", format!("copilot --resume={}", id(3))),
        ("devin", format!("devin --resume {}", id(4))),
        ("droid", format!("droid --resume {}", id(5))),
        ("hermes", format!("hermes --resume {}", id(6))),
        ("qodercli", format!("qodercli --resume {}", id(7))),
        ("qwen", format!("qwen --resume {}", id(8))),
        ("cursor", format!("cursor-agent --resume {}", id(9))),
        (
            "mastracode",
            "mastracode --thread 1764000000000-abcdef".into(),
        ),
        ("agy", format!("agy --conversation {}", id(11))),
        ("grok", format!("grok --resume {}", id(12))),
        (
            "kimi",
            "kimi --session 0b5c7a52-3d1e-4c5f-9a77-0d6b1c9e2f22".into(),
        ),
        (
            "kilo",
            "kilo --session ses_6a1b2c3d4e5f6a7b8c9d0e1f2a".into(),
        ),
        (
            "opencode",
            "opencode --session ses_5a1b2c3d4e5f6a7b8c9d0e1f2a".into(),
        ),
        ("omp", format!("omp --resume={file}")),
        ("pi", format!("pi --session {file}")),
        ("letta", format!("letta --conversation {}", id(18))),
    ];
    let plan = planned(&opts(true, true), &nobody(), &herd(AGENTS_OF_HERDR));
    let got: Vec<(&str, String)> = plan
        .panes()
        .filter_map(|p| Some((p.agent.as_deref()?, typed(p))))
        .collect();
    assert_eq!(got.len(), 18);
    for (agent, command) in want {
        let line = got.iter().find(|(a, _)| *a == agent).map(|(_, c)| c);
        assert_eq!(line, Some(&command), "{agent}");
        let known = AGENTS.iter().find(|k| k.name == agent).unwrap();
        assert!(command.starts_with(known.program));
    }
    for p in plan.panes().filter(|p| p.agent.is_some()) {
        assert_eq!(p.go.as_ref().unwrap().opens, Opens::This);
        // All of them are at work in herdr, so none starts, also with --run.
        assert_eq!(p.start, Start::Waits(Why::Runs(p.id.clone())));
    }
}

/// `lb agent spawn` and the import have the same idea of an agent's last conversation.
#[test]
fn the_last_conversation_is_opened_as_by_our_resume_rules() {
    use crate::agent::{Kind, build_spawn_cmd};
    for (kind, name) in [
        (Kind::Claude, "claude"),
        (Kind::Codex, "codex"),
        (Kind::Gemini, "gemini"),
        (Kind::Agy, "agy"),
    ] {
        let (_, resume, _) = build_spawn_cmd(kind, None, &[], None);
        let k = AGENTS.iter().find(|k| k.name == name).unwrap();
        assert_eq!(resume, argv(k.program, k.last, ""));
    }
}

/// One pane of `WORK` with another agent and no known conversation.
fn unknown(agent: &str) -> Herd {
    changed(WORK, |s| s["panes"][11]["agent"] = json!(agent))
}

#[test]
fn without_a_known_conversation_the_last_one_of_the_folder_or_a_new_one() {
    let go = |h: &Herd, id: &str| {
        let p = planned(&opts(true, false), &nobody(), h);
        pane(&p, id).go.clone().map(|g| (g.typed(), g.opens))
    };
    let last = |c: &str| Some((c.to_string(), Opens::Last));
    let new = |c: &str| Some((c.to_string(), Opens::New));
    for (agent, want) in [
        ("claude", last("claude --continue")),
        ("codex", last("codex resume --last")),
        ("gemini", last("gemini --resume latest")),
        ("agy", last("agy --continue")),
        // How these open the last one is not confirmed.
        ("opencode", new("opencode")),
        ("cursor", new("cursor-agent")),
        ("kiro", new("kiro-cli")),
        ("amp", new("amp")),
        // Not known at all.
        ("somebody", None),
    ] {
        assert_eq!(go(&unknown(agent), "w4:p1"), want, "{agent}");
    }
    let h = herd(WORK);
    // Two in one folder: the last conversation can be that of the other pane, or become it.
    assert_eq!(go(&h, "w2:p1"), new("claude"));
    assert_eq!(go(&h, "w2:p2"), new("claude"));
    // The other codex of this folder has a known one, and that can be the last.
    assert_eq!(go(&h, "w1:p4"), new("codex"));
}

#[test]
fn an_agent_of_that_folder_elsewhere_can_have_the_last_conversation() {
    let h = herd(WORK);
    let folder = "/Users/demo/code/api-fix-login";
    let opens = |live: bool, w: &World| {
        let p = planned(&opts(live, false), w, &h);
        pane(&p, "w4:p1").go.as_ref().unwrap().opens
    };
    assert_eq!(opens(true, &nobody()), Opens::Last);
    // In another session of herdr. For a file these can be the same panes, so they do not count.
    let others = World {
        others: Ok(vec![changed(WORK, |s| {
            s["panes"][0]["agent"] = json!("gemini");
            s["panes"][0]["agent_session"] = Value::Null;
            s["panes"][0]["foreground_cwd"] = json!(folder);
        })]),
        ..nobody()
    };
    assert_eq!(opens(true, &others), Opens::New);
    assert_eq!(opens(false, &others), Opens::Last);
    // In a pane here. The server calls agy gemini too.
    let here = |agent: &str, cwd: &str| {
        with_here(&state(
            "x",
            &[json!({ "id": "p1", "cwd": cwd, "agent": agent, "command": ["/bin/zsh"] })],
        ))
    };
    assert_eq!(opens(true, &here("gemini", folder)), Opens::New);
    assert_eq!(opens(true, &here("claude", folder)), Opens::Last);
    assert_eq!(opens(true, &here("gemini", API)), Opens::Last);
}

#[test]
fn the_users_own_resume_rule_comes_before_the_built_in_one() {
    let rule = |program: &str| {
        let words = match program {
            "claude" => "claude --continue --model opus",
            "gemini" => "gemini",
            "opencode" => "opencode --continue",
            _ => return None,
        };
        Some(words.split(' ').map(String::from).collect())
    };
    let o = Opts {
        rule: &rule,
        ..opts(true, false)
    };
    let go = |agent: &str| {
        let p = planned(&o, &nobody(), &unknown(agent));
        let g = pane(&p, "w4:p1").go.clone().unwrap();
        (g.typed(), g.opens)
    };
    let last = "claude --continue --model opus";
    assert_eq!(go("claude"), (last.into(), Opens::Last));
    assert_eq!(go("gemini"), ("gemini".into(), Opens::New));
    assert_eq!(go("opencode"), ("opencode --continue".into(), Opens::Last));
    // A known conversation is better than any rule, and a second pane must not get the last one.
    let p = planned(&o, &nobody(), &herd(WORK));
    let own = format!("claude --resume {CLAUDES}");
    assert_eq!(typed(pane(&p, "w1:p1")), own);
    assert_eq!(typed(pane(&p, "w2:p2")), "claude");
}

/// The path of a conversation is typed into a shell, so it is quoted.
#[test]
fn a_conversation_with_odd_characters_stays_one_word() {
    let file = "/Users/demo/it's a $(touch x) `y`;z.jsonl";
    let h = changed(WORK, |s| {
        s["panes"][0]["agent"] = json!("pi");
        s["panes"][0]["agent_session"] = json!({ "agent": "pi", "kind": "path", "value": file });
    });
    let p = planned(&opts(true, false), &nobody(), &h);
    let line = typed(pane(&p, "w1:p1"));
    assert_eq!(
        lb_common::open::split_shell_words(&line),
        ["pi", "--session", file],
        "{line}"
    );
}

/// The conversation of another agent, or of another kind than the agent opens, is not used.
#[test]
fn a_conversation_the_agent_cannot_open_is_not_used() {
    let with = |talk: Value| {
        let h = changed(WORK, |s| s["panes"][11]["agent_session"] = talk);
        let p = planned(&opts(true, false), &nobody(), &h);
        pane(&p, "w4:p1").go.clone().unwrap().opens
    };
    // gemini takes none by its id.
    assert_eq!(
        with(json!({ "agent": "gemini", "kind": "id", "value": "x1" })),
        Opens::Last
    );
    assert_eq!(
        with(json!({ "agent": "claude", "kind": "id", "value": "x1" })),
        Opens::Last
    );
    let h = changed(WORK, |s| {
        s["panes"][0]["agent_session"] =
            json!({ "agent": "claude", "kind": "path", "value": "/x/y.jsonl" });
    });
    let p = planned(&opts(true, false), &nobody(), &h);
    assert_eq!(typed(pane(&p, "w1:p1")), "claude --continue");
}

// ------------------------------------------------------------------ never two of one conversation

/// The start of the codex that has ended in herdr (`w1:p5`).
fn ended(o: &Opts, w: &World, h: &Herd) -> Start {
    pane(&planned(o, w, h), "w1:p5").start.clone()
}

#[test]
fn nothing_starts_without_run() {
    let h = apart();
    for live in [true, false] {
        let w = front("w1:p5", Front::Shell);
        let p = planned(&opts(live, false), &w, &h);
        assert!(p.panes().all(|p| p.start != Start::Now));
        let why = if live { Why::Ended } else { Why::Saved };
        assert_eq!(ended(&opts(live, false), &w, &h), Start::Waits(why));
    }
}

#[test]
fn with_run_only_what_herdr_says_has_ended_starts() {
    let h = apart();
    let o = opts(true, true);
    let p = planned(&o, &front("w1:p5", Front::Shell), &h);
    let now: Vec<&str> = p
        .panes()
        .filter(|p| p.start == Start::Now)
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(now, ["w1:p5"]);
    // An agent herdr does not recognise is at least a program in front.
    let w = front("w1:p5", program("node"));
    assert_eq!(ended(&o, &w, &h), Start::Waits(Why::Busy("node".into())));
    for w in [front("w1:p5", Front::Unknown), nobody()] {
        let Start::Waits(Why::Unsure(why)) = ended(&o, &w, &h) else {
            panic!("it is not known what runs there");
        };
        assert_eq!(why, "herdr does not say what runs in its pane");
    }
    let w = World {
        others: Err("herdr did not answer in time".into()),
        ..front("w1:p5", Front::Shell)
    };
    let why = Why::Unsure("herdr did not answer in time".into());
    assert_eq!(ended(&o, &w, &h), Start::Waits(why));
}

/// Another pane of herdr, in this session or another one, goes on with the same conversation.
#[test]
fn a_conversation_that_is_open_elsewhere_in_herdr_waits() {
    let o = opts(true, true);
    let shell = || front("w1:p5", Front::Shell);
    let codex = |id: &str, folder: &str| {
        let (id, folder) = (id.to_string(), folder.to_string());
        changed(WORK, move |s| {
            let p = &mut s["panes"][10];
            p["agent"] = json!("codex");
            p["foreground_cwd"] = json!(folder);
            p["agent_session"] = match id.as_str() {
                "" => Value::Null,
                id => json!({ "agent": "codex", "kind": "id", "value": id }),
            };
            // The other codex of this folder would be a reason of its own.
            s["panes"][3]["agent"] = Value::Null;
        })
    };
    let runs = Start::Waits(Why::Runs("w3:p1".into()));
    let quiet = codex("0199-other", "/x");
    // In the same session of herdr.
    assert_eq!(ended(&o, &shell(), &codex(CODEXS, "/x")), runs);
    assert_eq!(ended(&o, &shell(), &codex("", API)), runs);
    assert_eq!(ended(&o, &shell(), &codex("", "/x")), Start::Now);
    assert_eq!(ended(&o, &shell(), &quiet), Start::Now);
    // In another one.
    let beside = |h: Herd| World {
        others: Ok(vec![h]),
        ..shell()
    };
    assert_eq!(ended(&o, &beside(codex(CODEXS, "/x")), &quiet), runs);
    assert_eq!(ended(&o, &beside(codex("", API)), &quiet), runs);
    assert_eq!(
        ended(&o, &beside(codex("0199-other", API)), &quiet),
        Start::Now
    );
}

#[test]
fn a_conversation_that_is_open_here_waits() {
    let h = herd(WORK);
    let o = opts(false, true);
    let here = |p: Value| {
        let w = with_here(&state("x", &[p]));
        ended(&o, &w, &h)
    };
    let waits = Start::Waits(Why::Here("p7".into()));
    let p = |more: Value| {
        let mut p = json!({ "id": "p7", "cwd": "/x", "command": ["/bin/zsh"] });
        p.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        p
    };
    // Started with it, resumed with it, or made for it by an import and perhaps started since.
    assert_eq!(
        here(p(json!({ "command": ["codex", "resume", CODEXS] }))),
        waits
    );
    let resume = json!({ "agent": "codex", "resume": ["codex", "resume", CODEXS] });
    assert_eq!(here(p(resume)), waits);
    let mark = format!("w9:p1 codex {}", tail(CODEXS));
    let made = |origin: &str| {
        p(json!({ "lineage": { "parent": mark, "origin": origin, "label": "z", "forked_at": 1 } }))
    };
    assert_eq!(here(made("herdr")), waits);
    // Also by one from another session of herdr.
    assert_eq!(here(made("herdr/work")), waits);
    assert_eq!(here(made("elsewhere")), Start::Now);
    // A codex in this folder whose conversation is not known.
    let some = |cwd: &str| p(json!({ "agent": "codex", "cwd": cwd }));
    assert_eq!(here(some(API)), waits);
    assert_eq!(here(some("/x")), Start::Now);
    // Another conversation, another agent.
    let other = json!({ "cwd": API, "agent": "codex", "command": ["codex", "resume", "0199-x"] });
    assert_eq!(here(p(other)), Start::Now);
    assert_eq!(
        here(p(json!({ "cwd": API, "agent": "claude" }))),
        Start::Now
    );
}

/// The server calls agy gemini, and knows some agents only as others.
#[test]
fn agents_the_server_calls_differently_are_found_here() {
    for (agent, seen) in [("agy", "gemini"), ("cursor", "other"), ("copilot", "other")] {
        let h = unknown(agent);
        let folder = "/Users/demo/code/api-fix-login";
        let p = json!({ "id": "p7", "cwd": folder, "agent": seen, "command": ["/bin/zsh"] });
        let here = Here::read(&state("x", &[p]), ORIGIN);
        let theirs = h.panes().find(|p| p.id == "w4:p1").unwrap();
        assert!(here.panes[0].may_have(&opts(true, true), theirs), "{agent}");
    }
}

#[test]
fn two_panes_with_one_conversation_start_once() {
    // w3:p1 has no agent any more, but the conversation of w1:p5.
    let h = changed(WORK, |s| {
        s["panes"][10]["agent_session"] = s["panes"][4]["agent_session"].clone();
        s["panes"][10]["foreground_cwd"] = json!("/Users/demo/code");
    });
    let twice = Start::Waits(Why::Twice("w1:p5".into()));
    let p = planned(&opts(false, true), &nobody(), &h);
    assert_eq!(pane(&p, "w1:p5").start, Start::Now);
    assert_eq!(pane(&p, "w3:p1").start, twice);
    // The first one waits as well: still only one of them is said to be the one.
    let p = planned(&opts(false, false), &nobody(), &h);
    assert_eq!(pane(&p, "w1:p5").start, Start::Waits(Why::Saved));
    assert_eq!(pane(&p, "w3:p1").start, twice);
    // The first one runs in herdr: that is the better reason.
    let h = changed(WORK, |s| {
        s["panes"][10]["agent_session"] = s["panes"][0]["agent_session"].clone();
        s["panes"][10]["foreground_cwd"] = json!("/Users/demo/code");
    });
    let p = planned(&opts(true, true), &front("w3:p1", Front::Shell), &h);
    let runs = Start::Waits(Why::Runs("w1:p1".into()));
    assert_eq!(pane(&p, "w3:p1").start, runs);
}

#[test]
fn from_a_file_they_start_only_if_no_herdr_runs() {
    let h = herd(WORK);
    let o = opts(false, true);
    let p = planned(&o, &nobody(), &h);
    for p in p.panes().filter(|p| p.agent.is_some()) {
        assert_eq!(p.start, Start::Now, "{}", p.id);
    }
    let w = World {
        others: Ok(vec![herd(EMPTY)]),
        ..nobody()
    };
    let p = planned(&o, &w, &h);
    for p in p.panes().filter(|p| p.agent.is_some()) {
        assert_eq!(p.start, Start::Waits(Why::HerdrRuns), "{}", p.id);
    }
    let w = World {
        others: Err("herdr cannot be started: no".into()),
        ..nobody()
    };
    let why = Why::Unsure("herdr cannot be started: no".into());
    assert_eq!(ended(&o, &w, &h), Start::Waits(why));
}

/// The question can stay open for a while. What was to start is looked at once more.
#[test]
fn what_happens_during_the_question_is_seen() {
    let h = apart();
    let o = opts(true, true);
    let before = || planned(&o, &front("w1:p5", Front::Shell), &h);
    let mut p = before();
    assert_eq!(pane(&p, "w1:p5").start, Start::Now);
    let none = still(&o, &front("w1:p5", Front::Shell), &h, &all(&h), &mut p).unwrap();
    assert_eq!(none, Vec::<String>::new());
    assert_eq!(pane(&p, "w1:p5").start, Start::Now);

    // Somebody started it in herdr again.
    let now = World {
        own: Some(changed(WORK, |s| {
            s["panes"][3]["agent"] = Value::Null;
            s["panes"][4]["agent"] = json!("codex");
        })),
        ..front("w1:p5", Front::Shell)
    };
    let said = still(&o, &now, &h, &all(&h), &mut p).unwrap();
    assert_eq!(said, ["codex (w1:p5) runs in herdr, so it waits"]);
    assert_eq!(
        pane(&p, "w1:p5").start,
        Start::Waits(Why::Runs("w1:p5".into()))
    );
    // It does not start again when the reason is gone: the user was told that it waits.
    let said = still(&o, &front("w1:p5", Front::Shell), &h, &all(&h), &mut p).unwrap();
    assert!(said.is_empty());
    assert_ne!(pane(&p, "w1:p5").start, Start::Now);

    // A second import was faster.
    let made = state("api", &[imported("p9", "w1:p2", "api", API)]);
    let e = still(&o, &with_here(&made), &h, &all(&h), &mut before()).unwrap_err();
    assert!(
        e.to_string()
            .starts_with("w1:p2 was imported by something else meanwhile"),
        "{e}"
    );
}

#[test]
fn an_agent_whose_folder_is_gone_never_starts() {
    let h = changed(WORK, |s| s["panes"][4]["foreground_cwd"] = json!(GONE));
    let p = planned(&opts(false, true), &nobody(), &h);
    let p = pane(&p, "w1:p5");
    assert_eq!(p.start, Start::Waits(Why::Gone));
    assert_eq!(
        p.notes(),
        ["the folder is gone: your home folder", "does not start"]
    );
    // Nor when it went while the question was open.
    let (h, o) = (apart(), opts(true, true));
    let w = || front("w1:p5", Front::Shell);
    let mut p = planned(&o, &w(), &h);
    assert_eq!(pane(&p, "w1:p5").start, Start::Now);
    let now = Opts {
        is_folder: &|f| f != API,
        ..o
    };
    let said = still(&now, &w(), &h, &all(&h), &mut p).unwrap();
    assert_eq!(
        said,
        ["codex (w1:p5) has lost its folder, so it does not start"]
    );
    let p = pane(&p, "w1:p5");
    assert_eq!((p.gone, &p.start), (true, &Start::Waits(Why::Gone)));
}

/// A shell names a folder as it was typed, the system without links; herdr passes on both.
#[test]
fn a_folder_is_the_same_by_way_of_a_link() {
    let (o, linked) = (opts(true, true), "/link/code/api");
    assert_eq!(folder_of(herd(WORK).panes().next().unwrap()), Some(API));
    // Two codex in one folder: neither gets the last conversation.
    let both = changed(WORK, |s| {
        s["panes"][3]["foreground_cwd"] = json!(linked);
        s["panes"][3]["agent"] = Value::Null;
        s["panes"][3]["agent_session"] = Value::Null;
        s["panes"][4]["agent_session"] = Value::Null;
        s["panes"][4]["agent"] = json!("codex");
        s["panes"][10]["agent"] = json!("codex");
        s["panes"][10]["foreground_cwd"] = json!(linked);
    });
    let p = planned(&o, &nobody(), &both);
    for id in ["w1:p5", "w3:p1"] {
        assert_eq!(typed(pane(&p, id)), "codex", "{id}");
    }
    // One that is at work there, in herdr and here.
    let there = changed(WORK, |s| s["panes"][3]["foreground_cwd"] = json!(linked));
    let shell = || front("w1:p5", Front::Shell);
    let runs = Start::Waits(Why::Runs("w1:p4".into()));
    assert_eq!(ended(&o, &shell(), &there), runs);
    let codex = json!({ "id": "p7", "agent": "codex", "cwd": linked });
    let w = World {
        here: Here::read(&state("x", &[codex]), ORIGIN),
        ..shell()
    };
    let here = Start::Waits(Why::Here("p7".into()));
    assert_eq!(ended(&o, &w, &apart()), here);
    // A workspace that was renamed since its import.
    let was = state("x", &[imported("p1", "w1:p1", "before", linked)]);
    let p = planned(&o, &with_here(&was), &herd(WORK));
    assert_eq!(p.spaces[0].left_out, 1);
}

// ------------------------------------------------------------------ in words

#[test]
fn the_list_says_what_becomes_of_every_pane() {
    let h = apart();
    let w = World {
        fronts: HashMap::from([
            ("w1:p2".into(), program("node")),
            ("w1:p3".into(), program("cat")),
            ("w1:p5".into(), Front::Shell),
            ("w2:p5".into(), program("tail")),
        ]),
        ..nobody()
    };
    let p = planned(&opts(true, false), &w, &h);
    let home = Path::new("/Users/demo");
    let warnings = ["one thing".to_string()];
    let got = render(&p, &h, Some(home), &warnings) + &advice(&p);
    let want = r#"herdr 0.9.5: 4 workspaces, 6 tabs, 12 panes
warning: one thing

api (w1) becomes a session: 3 tabs, 5 panes
  code
    left, 60% x 100%: claude in ~/code/api - runs in herdr, waits here
    right top, 40% x 30%: shell "server" in ~/code/api - node runs there and is not moved
    right bottom, 40% x 70%: shell in ~/code/api/web - cat runs there and is not moved
  tab 2
    codex in ~/code/api/web - runs in herdr, waits here; herdr does not know the conversation: the last one of the folder
  agents
    codex in ~/code/api - has ended in herdr, waits here

쇼핑몰 (w2) becomes a session: 1 tab, 5 panes
  작업
    left, 25% x 100%: claude in ~/code/shop front - runs in herdr, waits here; herdr does not know the conversation: a new one
    middle top, 52% x 50%: claude in ~/code/shop front - runs in herdr, waits here; herdr does not know the conversation: a new one
    middle bottom left, 26% x 50%: shell in ~/code/shop front
    middle bottom right, 26% x 50%: shell "서버 로그" in ~/code/shop front - tail runs there and is not moved
    right, 23% x 100%: shell in ~/문서/보고서

old (w3) becomes a session: 1 tab, 1 pane
  tab 1
    shell in ~/code/old - the folder is gone: your home folder

fix login (w4) becomes a session: 1 tab, 1 pane
  tab 1
    gemini in ~/code/api-fix-login - runs in herdr, waits here; herdr does not know the conversation: the last one of the folder

Nothing in herdr is changed. Programs that run there cannot be moved: their panes open here as shells.
6 agents wait here for Enter, with the command typed in. Two at once on one conversation would work on the same files, so end an agent in herdr before you start it here.
--run starts 1 of them at once, if nothing works with its conversation any more.
"#;
    assert_eq!(got, want);
    // Beside a codex whose conversation is not known it is not sure that this one is free.
    let h = herd(WORK);
    let p = planned(&opts(true, false), &w, &h);
    let line = "    codex in ~/code/api - may be at work in w1:p4 of herdr, waits here\n";
    assert!(render(&p, &h, Some(home), &[]).contains(line));
    assert!(!advice(&p).contains("--run"));
}

#[test]
fn names_that_are_taken_or_look_like_ids_are_changed_and_said() {
    let h = changed(WORK, |s| {
        s["workspaces"][1]["label"] = json!("api");
        s["workspaces"][2]["label"] = json!("s2");
        s["panes"][0]["label"] = json!("server");
        s["panes"][2]["label"] = json!("p3");
        s["panes"][3]["label"] = json!("logs");
    });
    let there = json!({ "id": "p1", "cwd": "/x", "label": "logs", "command": ["/bin/zsh"] });
    let w = with_here(&state("api", &[there]));
    let p = planned(&opts(true, false), &w, &h);
    let names: Vec<&str> = p
        .spaces
        .iter()
        .map(|s| match &s.to {
            To::New(n) => n.as_str(),
            To::Old { .. } => panic!("{} is not here", s.id),
        })
        .collect();
    assert_eq!(names, ["api-2", "api-3", "s2-2", "fix login"]);
    let label = |id: &str| pane(&p, id).label.as_deref();
    assert_eq!(label("w1:p1"), Some("server"));
    assert_eq!(label("w1:p2"), Some("server-2"));
    assert_eq!(label("w1:p3"), None);
    assert_eq!(label("w1:p4"), Some("logs-2"));
    let said = render(&p, &h, None, &[]);
    for want in [
        "api (w1) becomes a session: 3 tabs, 5 panes - called api-2, because the name is taken here\n",
        "\"server-2\" in /Users/demo/code/api - the name server is taken here\n",
        "- the name p3 is left out, panes here have such ids\n",
        "\"logs-2\" in /Users/demo/code/api - the name logs is taken here; runs in herdr",
    ] {
        assert!(said.contains(want), "{want}\n{said}");
    }
}

#[test]
fn an_agent_nobody_knows_and_a_tab_nobody_drew_are_said() {
    let h = changed(WORK, |s| {
        s["panes"][11]["agent"] = json!("somebody");
        s["panes"][11]["cwd"] = Value::Null;
        s["panes"][11]["foreground_cwd"] = Value::Null;
        s["layouts"][0]["panes"] = json!([]);
    });
    let p = planned(&opts(true, false), &nobody(), &h);
    assert_eq!(pane(&p, "w4:p1").start, Start::Shell);
    let said = render(&p, &h, None, &[]);
    for want in [
        "    somebody - herdr names no folder: your home folder; how somebody goes on is not known here: \
         a shell\n",
        "  code - herdr did not say how it is divided: side by side\n",
        "    middle, 33% x 100%: shell \"server\" in /Users/demo/code/api\n",
    ] {
        assert!(said.contains(want), "{want}\n{said}");
    }
}

#[test]
fn places_have_simple_names() {
    let row = |across: bool, n: usize| {
        let parts = (0..n).map(|i| (1.0 / n as f64, Tree::Pane(format!("p{i}"))));
        let places = places(&Tree::Split {
            across,
            parts: parts.collect(),
        });
        (0..n)
            .map(|i| places[&format!("p{i}")].0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(row(true, 2), ["left", "right"]);
    assert_eq!(row(false, 2), ["top", "bottom"]);
    assert_eq!(row(true, 3), ["left", "middle", "right"]);
    assert_eq!(row(false, 3), ["top", "middle", "bottom"]);
    assert_eq!(
        row(true, 4),
        ["column 1", "column 2", "column 3", "column 4"]
    );
    assert_eq!(row(false, 4), ["row 1", "row 2", "row 3", "row 4"]);
}

#[test]
fn paths_are_shortened_only_below_the_home_folder() {
    let home = Some(Path::new("/Users/demo"));
    assert_eq!(short("/Users/demo", home), "~");
    assert_eq!(short("/Users/demo/a b", home), "~/a b");
    assert_eq!(short("/Users/demo2/a", home), "/Users/demo2/a");
    assert_eq!(short("/a", Some(Path::new("/"))), "/a");
    assert_eq!(short("/a", None), "/a");
    // It would read as something else.
    assert_eq!(short("/a/\u{202e}cba", None), "/a/cba");
}

/// What stands in the pane itself, for every reason to wait.
#[test]
fn a_waiting_pane_says_why_and_how_to_go_on() {
    let h = herd(WORK);
    let mut p = planned(&opts(true, false), &nobody(), &h);
    let codex = format!("codex resume {CODEXS}");
    let mut say = |why: Why| {
        let tabs = p.spaces[0].tabs.iter_mut();
        let mut panes = tabs.flat_map(|t| &mut t.panes);
        let p = panes.find(|p| p.id == "w1:p5").unwrap();
        p.start = Start::Waits(why);
        p.letter("api").unwrap()
    };
    let how = format!(
        "This goes on with its conversation (Enter is enough if it stands at the prompt):\n  {codex}\n"
    );
    let from = "From herdr (api, w1:p5): ";
    assert_eq!(
        say(Why::Runs("w1:p5".into())),
        format!(
            "{from}codex was at work there when this pane was made.\n\
             End it there first: two at once would work on the same files.\n{how}"
        )
    );
    assert_eq!(
        say(Why::Ended),
        format!("{from}codex has ended there.\n{how}")
    );
    let one = "Start only one of them:\ntwo at once would work on the same files.\n";
    for (why, words) in [
        (
            Why::Runs("w9:p1".into()),
            "may be at work in w9:p1 of herdr",
        ),
        (Why::Here("p3".into()), "may be at work in p3 here"),
        (
            Why::Twice("w1:p1".into()),
            "has the same conversation as w1:p1",
        ),
    ] {
        assert_eq!(say(why), format!("{from}codex {words}. {one}{how}"));
    }
    let sure = "Make sure that it has ended:\ntwo at once would work on the same files.\n";
    for (why, words) in [
        (Why::Saved, "was in herdr when the file was saved"),
        (Why::HerdrRuns, "may still run, because herdr does"),
        (
            Why::Busy("node".into()),
            "may still run, because node is in its pane in herdr",
        ),
        (
            Why::Unsure("herdr did not answer in time".into()),
            "may still run (herdr did not answer in time)",
        ),
    ] {
        assert_eq!(say(why), format!("{from}codex {words}. {sure}{how}"));
    }
    // Nothing is typed there, so nothing is said about Enter.
    assert_eq!(
        say(Why::Gone),
        format!("{from}codex worked there.\nThis goes on with its conversation:\n  {codex}\n")
    );
}

#[test]
fn a_shell_says_what_ran_there_and_what_is_gone() {
    let h = changed(WORK, |s| s["panes"][11]["agent"] = json!("somebody"));
    let w = front("w1:p2", program("node"));
    let p = planned(&opts(true, false), &w, &h);
    let letter = |id: &str, space: &str| pane(&p, id).letter(space);
    assert_eq!(
        letter("w1:p2", "api").unwrap(),
        "From herdr (api, w1:p2): node was running there. A running program cannot be moved; start it \
         again here.\n"
    );
    assert_eq!(
        letter("w3:p1", "old").unwrap(),
        "From herdr (old, w3:p1): The folder /Users/demo/code/old is gone, so this is your home \
         folder.\n"
    );
    assert_eq!(
        letter("w4:p1", "fix login").unwrap(),
        "From herdr (fix login, w4:p1): somebody was there. How it goes on with a conversation is not \
         known here, so start it yourself.\n"
    );
    // A shell that waited at its prompt needs no words.
    assert_eq!(letter("w1:p3", "api"), None);
}

/// herdr's snapshot has titles and could have more. Only names, folders and conversations are used.
#[test]
fn nothing_that_can_hold_a_secret_is_shown_or_stored() {
    let h = changed(WORK, |s| {
        for list in ["panes", "tabs", "workspaces", "agents"] {
            for p in s[list].as_array_mut().unwrap() {
                for k in [
                    "title",
                    "terminal_title",
                    "terminal_title_stripped",
                    "cmdline",
                    "custom_status",
                ] {
                    p[k] = json!("curl -H s3cret");
                }
                p["argv"] = json!(["x", "s3cret"]);
                p["env"] = json!({ "TOKEN": "s3cret" });
                p["tokens"] = json!({ "note": "s3cret" });
            }
        }
    });
    for o in [opts(true, false), opts(false, true)] {
        let p = planned(&o, &front("w1:p2", program("curl")), &h);
        let mut all = render(&p, &h, None, &[]) + &advice(&p);
        all += &plan_json(&p, None).to_string();
        for s in &p.spaces {
            let doc = doc_of(&o, s);
            all += &doc.to_string();
            for id in doc["panes"].as_object().unwrap().keys() {
                all += &text_of(&doc, id);
            }
        }
        assert!(all.contains("curl"));
        assert!(!all.contains("s3cret"), "{all}");
    }
}

// ------------------------------------------------------------------ once more

/// What `state.get` says after everything was imported and left as it is.
fn after(h: &Herd) -> Vec<Value> {
    let p = planned(&opts(true, false), &nobody(), h);
    let mut out = Vec::new();
    for s in &p.spaces {
        for p in s.tabs.iter().flat_map(|t| &t.panes) {
            let folder = p.folder.as_deref().filter(|_| !p.gone);
            let mut v = imported(
                &format!("p{}", out.len() + 1),
                &mark(p),
                &s.name,
                folder.unwrap_or("/Users/demo"),
            );
            v["label"] = json!(p.label);
            out.push(v);
        }
    }
    out
}

#[test]
fn a_second_run_makes_nothing_again() {
    let h = herd(WORK);
    let there = after(&h);
    assert_eq!(there[0]["lineage"]["parent"], "w1:p1 claude 0d6b1c9e2f11");
    assert_eq!(there[1]["lineage"]["parent"], "w1:p2");
    assert_eq!(there[3]["lineage"]["parent"], "w1:p4 codex");
    let w = with_here(&state("api", &there));
    let p = planned(&opts(true, false), &w, &h);
    assert!(p.is_empty());
    let said = render(&p, &h, None, &[]);
    let want = "\napi (w1) is here already as api (s1): nothing new, 5 panes left out\n\n쇼핑몰 (w2) is \
                here already as api (s1): nothing new, 5 panes left out\n";
    assert!(said.contains(want), "{said}");
    assert_eq!(advice(&p), "");
    // With --new it is made again, under names that are free.
    let o = Opts {
        new: true,
        ..opts(true, false)
    };
    let p = planned(&o, &w, &h);
    assert_eq!(p.panes().count(), 12);
    assert!(matches!(&p.spaces[0].to, To::New(n) if n == "api-2"));
    assert_eq!(pane(&p, "w1:p2").label.as_deref(), Some("server-2"));
    // A workspace of the same id in another session of herdr is another one.
    let two = "herdr/two".to_string();
    let w = World {
        here: Here::read(&state("api", &there), &two),
        ..nobody()
    };
    let o = Opts {
        origin: two,
        ..opts(true, false)
    };
    assert_eq!(planned(&o, &w, &h).panes().count(), 12);
}

#[test]
fn only_what_is_new_is_added_to_the_session() {
    let h = herd(WORK);
    let there: Vec<Value> = after(&h)
        .into_iter()
        // Neither the tab `agents` nor the right half of the tab `code` was there at that time.
        .filter(|p| {
            let mark = str_of(&p["lineage"], "parent");
            !["w1:p2", "w1:p3", "w1:p5"].contains(&mark.split(' ').next().unwrap())
        })
        .collect();
    let w = with_here(&state("my api", &there));
    let p = planned(&opts(true, false), &w, &h);
    let s = &p.spaces[0];
    assert!(matches!(&s.to, To::Old { id, name } if id == "s1" && name == "my api"));
    assert_eq!((s.tabs.len(), s.left_out), (2, 2));
    let (code, agents) = (&s.tabs[0], &s.tabs[1]);
    assert!(code.rest && !agents.rest);
    let ids: Vec<&str> = code.panes.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["w1:p2", "w1:p3"]);
    // They fill the tab that they get for themselves.
    assert_eq!(
        node(&code.tree),
        json!({
            "split": "column", "ratios": [0.3, 0.7],
            "children": [{ "pane": "w1:p2" }, { "pane": "w1:p3" }],
        })
    );
    // The pane herdr showed is here already, so none of these is the active one.
    assert_eq!(code.active, None);
    let said = render(&p, &h, None, &[]);
    for want in [
        "\napi (w1) is here already as my api (s1): 2 tabs, 3 panes more, 2 panes left out\n",
        "\n  code - its other panes are here already, so these get a tab of their own\n",
        "\n    top, 100% x 30%: shell \"server\" in /Users/demo/code/api\n",
    ] {
        assert!(said.contains(want), "{want}\n{said}");
    }
}

/// herdr gives `w1` to a new workspace once the old one is closed.
#[test]
fn an_id_that_herdr_uses_again_is_another_workspace() {
    let h = herd(WORK);
    let was = |workspace: &str, folder: &str| {
        let there = state("notes", &[imported("p1", "w1:p1", workspace, folder)]);
        let p = planned(&opts(true, false), &with_here(&there), &h);
        p.spaces[0].left_out
    };
    assert_eq!(was("notes", "/Users/demo/notes"), 0);
    // Renamed in herdr since, or the folder was changed there.
    assert_eq!(was("notes", API), 1);
    assert_eq!(was("api", "/Users/demo/notes"), 1);
}

#[test]
fn the_session_with_most_of_the_panes_gets_the_new_ones() {
    let h = herd(WORK);
    let mut there = after(&h);
    there.retain(|p| p["lineage"]["label"] == "api");
    let mut st = state("first", &there);
    // Three of its four panes were moved to a session of their own.
    let tabs = st["sessions"][0]["tabs"].as_array_mut().unwrap();
    let moved: Vec<Value> = tabs.drain(1..4).collect();
    tabs.truncate(1);
    let more = json!({ "id": "s2", "name": "second", "tabs": moved });
    st["sessions"].as_array_mut().unwrap().push(more);
    let p = planned(&opts(true, false), &with_here(&st), &h);
    let s = &p.spaces[0];
    assert!(matches!(&s.to, To::Old { id, .. } if id == "s2"));
    assert_eq!((s.tabs.len(), s.left_out), (1, 4));
}

#[test]
fn a_mark_from_somewhere_else_is_no_mark() {
    for lineage in [
        Value::Null,
        json!({ "parent": "w1:p1", "origin": null, "forked_at": 1 }),
        json!({ "parent": "w1:p1", "origin": "laptop", "label": "api", "forked_at": 1 }),
        json!({ "parent": "", "origin": "herdr", "label": "api", "forked_at": 1 }),
        json!({ "parent": 7, "origin": "herdr", "label": 8, "forked_at": 1 }),
    ] {
        let mut p = imported("p1", "", "api", API);
        p["lineage"] = lineage;
        let here = Here::read(&state("api", &[p]), ORIGIN);
        assert!(here.panes[0].from.is_none());
    }
    // A server without anything.
    for v in [
        Value::Null,
        json!({}),
        json!({ "sessions": 1, "panes": [] }),
    ] {
        assert!(Here::read(&v, ORIGIN).panes.is_empty());
    }
}

#[test]
fn the_conversation_in_a_command_is_found() {
    let named = |c: &str| {
        let words: Vec<String> = c.split(' ').map(String::from).collect();
        named_talk(&words)
    };
    for c in [
        "claude --resume x1",
        "claude --resume=x1",
        "claude --model opus -r x1",
        "claude --session-id x1",
        "codex resume x1",
        "pi --session x1",
        "agy --conversation x1",
        "mastracode --thread x1",
    ] {
        assert_eq!(named(c).as_deref(), Some("x1"), "{c}");
    }
    for c in [
        "claude",
        "claude --continue",
        "claude --resume",
        "claude --resume=",
        "codex resume --last",
        "gemini --resume latest",
        "resume x1",
    ] {
        assert_eq!(named(c), None, "{c}");
    }
    assert_eq!(named_talk(&[]), None);
    assert_eq!(tail(CLAUDES), "0d6b1c9e2f11");
    assert_eq!(tail("짧은 이름"), "짧은 이름");
}

// ------------------------------------------------------------------ the documents

#[test]
fn the_document_has_the_tabs_as_herdr_shows_them() {
    let h = herd(WORK);
    let o = opts(true, false);
    let p = planned(&o, &front("w2:p5", program("tail")), &h);
    let d = doc_of(&o, &p.spaces[0]);
    assert_eq!(d["format"], "ladybird.session");
    assert_eq!(d["version"], 1);
    assert_eq!(d["session"]["name"], "api");
    assert_eq!(d["session"]["active_tab"], 0);
    let tabs = &d["session"]["tabs"];
    assert_eq!(
        tabs[0],
        json!({
            "title": "code", "active_pane": "w1:p1", "zoomed": null,
            "layout": { "split": "row", "ratios": [0.6, 0.4], "children": [
                { "pane": "w1:p1" },
                { "split": "column", "ratios": [0.3, 0.7],
                  "children": [{ "pane": "w1:p2" }, { "pane": "w1:p3" }] },
            ] },
        })
    );
    // herdr's own number is no title.
    assert_eq!(tabs[1]["title"], Value::Null);
    assert_eq!(tabs[2]["title"], "agents");
    let p1 = &d["panes"]["w1:p1"];
    assert_eq!((&p1["shell"], &p1["cwd"]), (&json!(true), &json!(API)));
    assert_eq!(p1.get("command"), None);
    assert_eq!(
        (&p1["lineage"]["origin"], &p1["lineage"]["label"]),
        (&json!("herdr"), &json!("api"))
    );
    assert!(text_of(&d, "w1:p1").starts_with("From herdr (api, w1:p1): claude was at work there"));
    assert!(text_of(&d, "w1:p1").contains(&format!("\r\n  claude --resume {CLAUDES}")));
    assert_eq!(d["panes"]["w1:p2"]["label"], "server");

    let d = doc_of(&o, &p.spaces[1]);
    let tab = &d["session"]["tabs"][0];
    assert_eq!(
        (&tab["title"], &tab["active_pane"], &tab["zoomed"]),
        (&json!("작업"), &json!("w2:p4"), &json!("w2:p4"))
    );
    assert_eq!(d["panes"]["w2:p5"]["label"], "서버 로그");
    assert_eq!(d["panes"]["w2:p3"]["cwd"], "/Users/demo/문서/보고서");
    assert!(text_of(&d, "w2:p5").contains("tail was running there."));
    // The folder is gone.
    let d = doc_of(&o, &p.spaces[2]);
    assert_eq!(d["panes"]["w3:p1"]["cwd"], "/Users/demo");
    assert!(text_of(&d, "w3:p1").contains("The folder /Users/demo/code/old is gone"));
}

#[test]
fn only_what_starts_has_a_command() {
    let h = apart();
    let o = opts(true, true);
    let p = planned(&o, &front("w1:p5", Front::Shell), &h);
    let d = doc_of(&o, &p.spaces[0]);
    let p5 = &d["panes"]["w1:p5"];
    let command = json!(["codex", "resume", CODEXS]);
    assert_eq!((&p5["command"], &p5["resume"]), (&command, &command));
    assert_eq!(p5["shell"], false);
    assert_eq!(p5.get("scrollback_b64"), None);
    for id in ["w1:p1", "w1:p2", "w1:p3", "w1:p4"] {
        let p = &d["panes"][id];
        assert_eq!(
            (&p["shell"], p.get("command")),
            (&json!(true), None),
            "{id}"
        );
    }
    // After a restart the server's own rule would open the last conversation of the folder in both of
    // these.
    let o = opts(false, true);
    let d = doc_of(&o, &planned(&o, &nobody(), &h).spaces[1]);
    let (own, claude) = (|id: &str| d["panes"][id].clone(), json!(["claude"]));
    for id in ["w2:p1", "w2:p2"] {
        let p = own(id);
        assert_eq!((&p["command"], &p["resume"]), (&claude, &claude), "{id}");
    }
}

/// `tabs` tabs with `each` panes in one workspace.
fn big(tabs: usize, each: usize) -> Herd {
    let tab = |t: usize| json!({ "tab_id": format!("w1:t{t}"), "workspace_id": "w1", "number": t });
    let pane = |t: usize, p: usize| json!({ "pane_id": format!("w1:p{t}-{p}"), "tab_id": format!("w1:t{t}"), "cwd": "/x" });
    let panes = (0..tabs).flat_map(|t| (0..each).map(move |p| pane(t, p)));
    let v = json!({
        "protocol": 22,
        "workspaces": [{ "workspace_id": "w1", "label": "big", "active_tab_id": "w1:t70" }],
        "tabs": (0..tabs).map(tab).collect::<Vec<_>>(),
        "panes": panes.collect::<Vec<_>>(),
    });
    Herd::read(&v, &mut |_| None).unwrap()
}

#[test]
fn a_big_workspace_is_made_in_portions_the_server_takes() {
    let o = opts(true, false);
    for (tabs, each, want) in [
        (64, 4, vec![64]),
        (65, 1, vec![64, 1]),
        (130, 1, vec![64, 64, 2]),
        (3, 100, vec![2, 1]),
        (3, 256, vec![1, 1, 1]),
        (64, 5, vec![51, 13]),
    ] {
        let p = planned(&o, &nobody(), &big(tabs, each));
        let s = &p.spaces[0];
        let parts = portions(&s.tabs);
        let sizes: Vec<usize> = parts.iter().map(|p| p.len()).collect();
        assert_eq!(sizes, want, "{tabs} tabs with {each} panes");
        let mut seen = 0;
        for part in parts {
            let d = document(&o, s, part, 0, None);
            let n = d["panes"].as_object().unwrap().len();
            assert!(part.len() <= MAX_TABS && n <= MAX_PANES);
            seen += n;
        }
        assert_eq!(seen, tabs * each);
    }
    assert!(portions(&[]).is_empty());
    // The tab that was shown, wherever it is.
    let p = planned(&o, &nobody(), &big(80, 1));
    assert_eq!(p.spaces[0].active, 70);
}

// ------------------------------------------------------------------ for programs, and the rest

#[test]
fn json_has_everything_the_words_say() {
    let h = herd(WORK);
    let w = front("w1:p2", program("node"));
    let v = plan_json(&planned(&opts(true, false), &w, &h), None);
    let api = &v[0];
    assert_eq!(
        (
            &api["id"],
            &api["action"],
            &api["session_name"],
            &api["session"]
        ),
        (&json!("w1"), &json!("new"), &json!("api"), &Value::Null)
    );
    let panes = &api["tabs"][0]["panes"];
    let got = panes[0].clone();
    assert_eq!(
        got,
        json!({
            "id": "w1:p1", "name": null, "folder": API, "folder_gone": false, "agent": "claude",
            "command": ["claude", "--resume", CLAUDES], "opens": "this",
            "start": "waits", "why": "runs_in_herdr", "program": null,
            "place": "left", "width": 0.6, "height": 1.0,
            "notes": ["runs in herdr, waits here"],
        })
    );
    assert_eq!(
        (&panes[1]["start"], &panes[1]["program"], &panes[1]["name"]),
        (&json!("shell"), &json!("node"), &json!("server"))
    );
    assert_eq!(v[2]["tabs"][0]["panes"][0]["folder_gone"], true);
    assert_eq!(v[3]["tabs"][0]["panes"][0]["opens"], "last");
    // Everything is here already.
    let w = with_here(&state("api", &after(&h)));
    let v = plan_json(&planned(&opts(true, false), &w, &h), None);
    assert_eq!(
        (&v[0]["action"], &v[0]["session"], &v[0]["left_out"]),
        (&json!("none"), &json!("s1"), &json!(5))
    );
}

#[test]
fn every_reason_has_a_code_of_its_own() {
    let all = [
        Why::Runs("w1:p1".into()),
        Why::Ended,
        Why::Saved,
        Why::Busy("x".into()),
        Why::Here("p1".into()),
        Why::Twice("w1:p1".into()),
        Why::HerdrRuns,
        Why::Unsure("x".into()),
        Why::Gone,
    ];
    let codes: HashSet<&str> = all.iter().map(Why::code).collect();
    let words: HashSet<String> = all.iter().map(|w| w.words("w2:p2")).collect();
    assert_eq!((codes.len(), words.len()), (all.len(), all.len()));
}

#[test]
fn workspaces_are_chosen_by_name_or_id() {
    let h = changed(WORK, |s| s["workspaces"][3]["label"] = json!("쇼핑몰"));
    let pick = |w: &[&str]| {
        let w: Vec<String> = w.iter().map(|s| s.to_string()).collect();
        choose(&h, &w).map(|s| {
            let mut s: Vec<String> = s.into_iter().collect();
            s.sort();
            s.join(" ")
        })
    };
    assert_eq!(pick(&[]).unwrap(), "w1 w2 w3 w4");
    assert_eq!(pick(&["api"]).unwrap(), "w1");
    assert_eq!(pick(&["w3", "api"]).unwrap(), "w1 w3");
    // Two of one name are both meant.
    assert_eq!(pick(&["쇼핑몰"]).unwrap(), "w2 w4");
    let e = pick(&["api", "ap\u{1b}[31mi"]).unwrap_err().to_string();
    assert_eq!(
        e,
        "herdr has no workspace \"ap[31mi\"; name one: api (w1), 쇼핑몰 (w2), old (w3), 쇼핑몰 (w4)"
    );
    let e = choose(&herd(EMPTY), &["x".into()]).unwrap_err().to_string();
    assert!(e.ends_with("name one: there are none"), "{e}");
}

/// Only the chosen workspaces are made, but an agent in another one still counts.
#[test]
fn a_choice_does_not_hide_what_runs_elsewhere() {
    let h = changed(WORK, |s| {
        s["panes"][11]["agent"] = json!("claude");
        s["panes"][11]["foreground_cwd"] = json!("/Users/demo/code/shop front");
        s["panes"][6]["agent"] = Value::Null;
    });
    let chosen = choose(&h, &["w4".into()]).unwrap();
    let p = plan(&opts(true, false), &nobody(), &h, &chosen);
    assert_eq!(p.spaces.len(), 1);
    // w2:p1 is a claude in the same folder.
    assert_eq!(typed(pane(&p, "w4:p1")), "claude");
}

#[test]
fn herdrs_keys_are_offered_until_they_are_on() {
    let dir = TestDir::new("import-keys");
    let on = |lua: Option<&str>| {
        let file = dir.join("init.lua");
        match lua {
            Some(l) => std::fs::write(&file, l).unwrap(),
            None => {
                let _ = std::fs::remove_file(&file);
            }
        }
        let keys = Keys::read(&dir);
        assert_eq!(keys.file, file);
        assert_eq!(keys.json()["on"], keys.on);
        assert_eq!(keys.words(None).contains(RECIPE_LINE), !keys.on);
        assert!(keys.words(None).contains("docs/moving-from-herdr.md"));
        keys.on
    };
    assert!(!on(None));
    assert!(!on(Some("-- nothing yet\n")));
    // As in examples/init.lua.
    assert!(!on(Some(&format!("  -- {RECIPE_LINE}\n"))));
    assert!(on(Some(&format!("local x = 1\n  {RECIPE_LINE}\n"))));
    assert!(on(Some(
        "require('recipes.herdr-keys').setup { prefix = 'ctrl+a' }"
    )));
}

/// The line that is shown to the user is one that works.
#[test]
fn the_line_for_init_lua_switches_the_keys_on() {
    let dir = TestDir::new("import-line");
    std::fs::write(dir.join("init.lua"), RECIPE_LINE).unwrap();
    let (cfg, err) = lb_config::Config::load(&dir);
    assert_eq!(err, None);
    let bound = cfg
        .keymap
        .iter()
        .any(|b| b.keys == "ctrl+b c" && b.action == "tab.new");
    assert!(bound);
}

#[test]
fn a_herdr_that_does_not_answer_is_explained() {
    let said = |t: Trouble, s: Option<&str>| no_answer(&t, s).to_string();
    let missing = said(Trouble::Missing, None);
    assert!(missing.starts_with("there is no `herdr` on the PATH"));
    assert!(missing.contains("; pass --from FILE"));
    let off = Trouble::Off("no server is running".into());
    assert!(said(off.clone(), None).starts_with("herdr is not running, and only a running one"));
    let two = said(off, Some("two"));
    assert!(
        two.starts_with("herdr's session two is not running"),
        "{two}"
    );
    assert!(two.contains("herdr session list"));
    let other = said(Trouble::Other("herdr did not answer in time".into()), None);
    assert!(other.starts_with("herdr did not answer in time; see `herdr status`"));
}
